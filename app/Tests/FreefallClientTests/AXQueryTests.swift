import AppKit
import Foundation
import Testing
@testable import FreefallClient
@testable import FreefallCore

@Suite struct AXQueryTests {
    @Test func rolesNormalizeToTheQueryVocabulary() {
        #expect(AXFilteredQuery.normalizedRole(role: "AXButton", subrole: "") == "button")
        #expect(AXFilteredQuery.normalizedRole(role: "AXTextField", subrole: "") == "field")
        #expect(AXFilteredQuery.normalizedRole(role: "AXTextField", subrole: "AXSearchField") == "searchfield")
        #expect(AXFilteredQuery.normalizedRole(role: "AXPopUpButton", subrole: "") == "popupbutton")
        #expect(AXFilteredQuery.normalizedRole(role: "AXStaticText", subrole: "") == "text")
        #expect(AXFilteredQuery.normalizedRole(role: "AXSomethingNew", subrole: "") == "other")
    }

    @Test func textIsCollapsedAndClipped() {
        #expect(AXFilteredQuery.clip("  Search\n  now  ") == "Search now")
        #expect(AXFilteredQuery.clip(String(repeating: "a", count: 500)).count == 200)
    }

    @Test func boundsAreFramePixels() {
        let m = Mapping(shotW: 1280, shotH: 800,
                        display: DisplayGeometry(id: 1, x: 0, y: 0, widthPt: 1280, heightPt: 800, scale: 1))
        #expect(AXFilteredQuery.bounds(of: CGRect(x: 700, y: 130, width: 68, height: 28), mapping: m) == [700, 130, 68, 28])
        #expect(AXFilteredQuery.bounds(of: CGRect(x: 0, y: 0, width: 0, height: 28), mapping: m) == nil)
    }

    @Test func noAppIsNoTargetAndMismatchReadsNothing() {
        var q = AXQuery(query_id: "q1")
        q.only_visible = true
        let noApp = AXFilteredQuery.run(app: nil, mapping: nil, query: q)
        #expect(noApp.error == "no_target_app" && noApp.matches.isEmpty && noApp.fallbackRecommended)
        q.app_name = "freefall-no-such-app-\(UUID().uuidString)"
        let mismatch = AXFilteredQuery.run(app: .current, mapping: nil, query: q)
        #expect(mismatch.error == "app_mismatch" && mismatch.app == nil && mismatch.matches.isEmpty)
    }
}
