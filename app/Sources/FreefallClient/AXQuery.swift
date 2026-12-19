import AppKit
import ApplicationServices
import FreefallCore

/// Filtered accessibility queries (`query_ui`, capability
/// `ax.query.filtered`): a deterministic walk over the bound target app's
/// accessibility tree, filtering natively during traversal so only compact
/// matches cross the wire. The raw tree never leaves the client.
///
/// Privacy: only the app the session is bound to is read; password fields
/// and everything under them are pruned before any name or value is read;
/// `app_name` is an assertion against the bound target, never a selector.
public enum AXFilteredQuery {
    public struct Outcome {
        public var app: String?
        public var matches: [AXQueryElement] = []
        public var truncated = false
        public var fallbackRecommended = true
        public var error: String?
    }

    static let maxVisited = 4000
    static let maxTextChars = 200

    /// Canonical roles the planner can act on (mirrors the Rust clients).
    static let interactive: Set<String> = [
        "button", "checkbox", "radio", "menuitem", "menubutton", "popupbutton",
        "link", "disclosure", "tab", "field", "textarea", "searchfield",
        "combobox", "cell", "row", "slider", "incrementor", "colorwell",
        "document", "terminal",
    ]

    /// Raw AX role (and subrole) to the normalized query role vocabulary.
    public static func normalizedRole(role: String, subrole: String) -> String {
        switch role {
        case "AXButton": return "button"
        case "AXCheckBox": return "checkbox"
        case "AXRadioButton": return "radio"
        case "AXMenuItem", "AXMenuBarItem": return "menuitem"
        case "AXMenuButton": return "menubutton"
        case "AXPopUpButton": return "popupbutton"
        case "AXLink": return "link"
        case "AXDisclosureTriangle": return "disclosure"
        case "AXTab": return "tab"
        case "AXTextField": return subrole == "AXSearchField" ? "searchfield" : "field"
        case "AXSearchField": return "searchfield"
        case "AXTextArea": return "textarea"
        case "AXComboBox": return "combobox"
        case "AXCell": return "cell"
        case "AXRow": return "row"
        case "AXSlider": return "slider"
        case "AXIncrementor": return "incrementor"
        case "AXColorWell": return "colorwell"
        case "AXHeading": return "heading"
        case "AXStaticText": return "text"
        case "AXImage": return "image"
        case "AXWindow": return "window"
        case "AXList", "AXOutline": return "list"
        case "AXTable": return "table"
        case "AXGroup", "AXScrollArea", "AXSplitGroup", "AXLayoutArea",
             "AXToolbar", "AXTabGroup", "AXMenu", "AXMenuBar":
            return "group"
        case "AXWebArea", "AXDocument": return "document"
        default: return "other"
        }
    }

    static func clip(_ s: String) -> String {
        let collapsed = s.split(whereSeparator: { $0.isWhitespace }).joined(separator: " ")
        return String(collapsed.prefix(maxTextChars))
    }

    /// Answer one filtered query against the bound target `app`. Call off
    /// the main thread: a hung app answers late, bounded by the deadline.
    public static func run(app: NSRunningApplication?, mapping: Mapping?, query q: AXQuery) -> Outcome {
        var out = Outcome()
        guard let app else {
            out.error = "no_target_app"
            return out
        }
        if let want = q.app_name {
            let name = app.localizedName ?? ""
            guard name.caseInsensitiveCompare(want.trimmingCharacters(in: .whitespaces)) == .orderedSame else {
                out.error = "app_mismatch"  // reads nothing, names no other app
                return out
            }
        }
        guard AXPermission.trusted, let m = mapping else {
            out.app = app.localizedName
            out.error = "ax_unavailable"
            return out
        }
        out.app = app.localizedName
        let timeoutMs = min(max(q.timeout_ms ?? 700, 50), 5000)
        let deadline = Date().addingTimeInterval(Double(timeoutMs) / 1000)
        // One lazy-tree retry (Chromium/Electron build their tree on first
        // touch) when the first walk finds nothing to act on.
        for attempt in 0..<2 {
            if attempt > 0 {
                let left = deadline.timeIntervalSinceNow
                if left <= 0 { break }
                SecureFieldMask.enableManualAccessibility(pid: app.processIdentifier, force: true)
                Thread.sleep(forTimeInterval: min(left, 0.05))
            }
            out = walk(app: app, mapping: m, query: q, deadline: deadline)
            if !(out.matches.isEmpty && out.fallbackRecommended && out.error == nil) { break }
            if Date() >= deadline { break }
        }
        return out
    }

    static func walk(app: NSRunningApplication, mapping m: Mapping, query q: AXQuery, deadline: Date) -> Outcome {
        var out = Outcome(app: app.localizedName)
        let onlyVisible = q.only_visible ?? true
        let onlyInteractive = q.only_interactive ?? true
        let maxDepth = min(max(q.max_depth ?? 24, 1), 32)
        let maxResults = min(max(q.max_results ?? 40, 1), 150)
        let needles = ([q.text_contains].compactMap { $0 } + (q.text_contains_any ?? [])).map { $0.lowercased() }
        let root = AXNode.application(pid: app.processIdentifier)
        AXUIElementSetMessagingTimeout(root.element, Float(max(0.05, min(0.25, deadline.timeIntervalSinceNow))))
        let windows = root.allWindows
        let transient = AXSearch.transientRoots(root, windows: windows)
        // Open menus/popovers/sheets first, as in `AXSearch.collect`. Each
        // node carries its nearest named ancestor and the dialog text it
        // sits in, as in the element table: the safety gate reads both.
        var stack: [(AXNode, Int, Bool, String, String)] = windows.map { ($0, 0, false, "", "") }
        stack += transient.reversed().map {
            ($0.node, 0, true, "", ElementContext.inheritedDialogText($0.node))
        }
        var visited = 0
        var relevant = 0  // passed visible/interactive before role/text filters
        var timedOut = false
        while let (n, depth, isRoot, ancestor, dialog) = stack.popLast() {
            visited += 1
            if visited > maxVisited {
                out.truncated = true
                break
            }
            if visited % 128 == 0 && Date() >= deadline {
                out.truncated = true
                timedOut = true
                break
            }
            if !isRoot, transient.contains(where: { CFEqual($0.node.element, n.element) }) { continue }
            let role = n.role, subrole = n.subrole
            if AXSearch.isSecure(role: role, subrole: subrole) { continue }  // and nothing under it
            let canonical = normalizedRole(role: role, subrole: subrole)
            let f = n.frame
            let bounds = f.flatMap { bounds(of: $0, mapping: m) }
            let centreOnFrame = f.map { m.toShot($0.midX, $0.midY) != nil } ?? false
            let visible = (f.map { $0.width > 1 && $0.height > 1 } ?? false) && centreOnFrame
            let isInteractive = interactive.contains(canonical)
            let semantic: Set<String> = ["window", "document", "terminal", "heading", "navigation",
                "main", "banner", "contentinfo", "complementary", "region", "form", "table", "list", "search"]
            let outlineOK = q.outline == true && (semantic.contains(canonical) || canonical == "group")
            if bounds != nil, (!onlyVisible || visible || outlineOK),
               (!onlyInteractive || isInteractive || outlineOK) {
                relevant += 1
                let roleOK = q.roles?.contains(canonical) ?? true
                if roleOK {
                    let title = n.title, label = n.label
                    let placeholder = n.string("AXPlaceholderValue") ?? ""
                    let help = n.string(kAXHelpAttribute) ?? ""
                    let value = n.value ?? ""
                    let name = [title, label, placeholder, help, n.identifier]
                        .first(where: { !$0.trimmingCharacters(in: .whitespaces).isEmpty })
                    let textOK = needles.isEmpty || needles.contains { needle in
                        [title, label, placeholder, help, n.identifier, value]
                            .contains { $0.lowercased().contains(needle) }
                    }
                    let withinOK = q.within.map { w in
                        [title, label, ancestor, dialog].contains {
                            $0.lowercased().contains(w.lowercased())
                        }
                    } ?? true
                    if textOK, withinOK, name != nil || isInteractive || outlineOK {
                        if out.matches.count >= maxResults {
                            out.truncated = true
                            break
                        }
                        out.matches.append(match(id: out.matches.count + 1, node: n, role: canonical,
                                                 name: name, label: label, placeholder: placeholder,
                                                 help: help, ancestor: ancestor, dialog: dialog,
                                                 value: value, bounds: bounds!, visible: visible))
                    }
                }
            }
            if depth < maxDepth {
                if !AXNode.textRoles.contains(role) {
                    let own = n.title.isEmpty ? n.label : n.title
                    let childAncestor = ElementContext.ancestor(role: role, ownName: own, inherited: ancestor)
                    let ownDialog = ElementContext.isDialog(role: role, subrole: subrole, title: own)
                        ? AXSearch.dialogText(n, title: own) : ""
                    let childDialog = ownDialog.isEmpty ? dialog : ownDialog
                    stack.append(contentsOf: n.children.reversed().map {
                        ($0, depth + 1, false, childAncestor, childDialog)
                    })
                }
            } else if !n.children.isEmpty {
                out.truncated = true
            }
        }
        if timedOut && out.matches.isEmpty { out.error = "ax_timeout" }
        out.fallbackRecommended = out.error != nil || (out.matches.isEmpty && relevant == 0)
        return out
    }

    /// Frame pixels for a global-points rect; the origin may sit off-frame
    /// when the query allows invisible elements.
    static func bounds(of f: CGRect, mapping m: Mapping) -> [Int]? {
        guard f.width > 0, f.height > 0, m.display.widthPt > 0, m.display.heightPt > 0 else { return nil }
        let sx = Double(m.shotW) / m.display.widthPt
        let sy = Double(m.shotH) / m.display.heightPt
        return [
            Int(((f.minX - m.display.x) * sx).rounded()),
            Int(((f.minY - m.display.y) * sy).rounded()),
            max(1, Int((f.width * sx).rounded())),
            max(1, Int((f.height * sy).rounded())),
        ]
    }

    static func match(id: Int, node n: AXNode, role: String, name: String?, label: String,
                      placeholder: String, help: String, ancestor: String, dialog: String,
                      value: String, bounds: [Int], visible: Bool) -> AXQueryElement {
        var states = [n.enabled ? "enabled" : "disabled"]
        if visible { states.append("visible") }
        if (n.attr(kAXFocusedAttribute) as? Bool) == true { states.append("focused") }
        if (n.attr(kAXSelectedAttribute) as? Bool) == true { states.append("selected") }
        if ["checkbox", "radio", "menuitem"].contains(role),
           let v = n.attr(kAXValueAttribute) as? NSNumber, v.intValue != 0 {
            states.append("checked")
        }
        if (n.attr(kAXExpandedAttribute) as? Bool) == true { states.append("expanded") }
        let axActions = n.actions
        var actions: [String] = []
        if axActions.contains(kAXPressAction) { actions.append("press") }
        if interactive.contains(role) || n.isSettable(kAXFocusedAttribute) { actions.append("focus") }
        if ["field", "textarea", "searchfield", "combobox", "slider"].contains(role),
           n.isSettable(kAXValueAttribute) {
            actions.append("set_value")
        }
        if axActions.contains(kAXIncrementAction) { actions.append("increment") }
        if axActions.contains(kAXDecrementAction) { actions.append("decrement") }
        if axActions.contains(kAXShowMenuAction) { actions.append("show_menu") }
        let clippedName = name.map(clip).flatMap { $0.isEmpty ? nil : $0 }
        let clippedValue = clip(value)
        func clipped(_ v: String) -> String? {
            let c = clip(v)
            return c.isEmpty ? nil : c
        }
        return AXQueryElement(id: id, role: role, name: clippedName,
                              label: clipped(label).flatMap { $0 == clippedName ? nil : $0 },
                              placeholder: clipped(placeholder).flatMap { $0 == clippedName ? nil : $0 },
                              help: clipped(help).flatMap { $0 == clippedName ? nil : $0 },
                              ancestor: clippedName == nil ? clipped(ancestor) : nil,
                              dialog: clipped(dialog),
                              value: clippedValue.isEmpty ? nil : clippedValue,
                              bounds: bounds, states: states, supported_actions: actions)
    }
}
