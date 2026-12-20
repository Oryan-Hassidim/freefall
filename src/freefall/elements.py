"""Accessibility element tables from the client (`ax.elements`, PROTOCOL.md).

The client reads the target app's accessibility tree into a numbered table
(id, role, name, value, enabled, rect in the frame's pixels) and pushes it
when it changes. The planner gets it next to the screenshot and may act on an
element by id (`press #12`, `type #7 "Jev"`, `focus #3`) instead of guessing
pixels. The client re-reads the element before acting and refuses with
`stale_target` when its role, name or frame changed since the table.

Privacy: tables are accepted only from a client that limits capture and input
to one target app; the client reads only that app's process. Elements whose
centre is outside the frame are dropped here as well, so nothing the
screenshot does not show reaches a model through the table.
"""

from __future__ import annotations

import asyncio
import time
import unicodedata
from collections.abc import Iterator
from dataclasses import dataclass, field
from typing import Any

from .commands import element_name, element_role, quote

MAX_ELEMENTS = 150  # what the prompt may carry; the client sends at most this many
MAX_WIRE_ELEMENTS = 300  # a table longer than this is refused outright
MAX_TEXT = 200
PROMPT_VALUE_CHARS = 60
# help: the AX help text (tooltip); ancestor: the nearest named ancestor of an
# element without a name of its own; dialog: the title and text of the dialog,
# sheet or alert around it. The safety gate reads all three.
TEXT_KEYS = ("title", "label", "placeholder", "id", "value", "help", "ancestor", "dialog")
# layer: the open menu, popover, sheet or dialog an element sits in. The
# client lists those elements first; the prompt marks them, so the model
# targets what is on top instead of a control behind it with the same name.
LAYERS = ("menu", "popover", "sheet", "dialog")
# Filtered accessibility queries (`query_ui`, protocol/accessibility-query-
# spec.md): the client filters natively during its traversal; the brain only
# validates the request it sends and cleans the compact result it gets back.
QUERY_ROLES = (
    "button",
    "checkbox",
    "radio",
    "menuitem",
    "menubutton",
    "popupbutton",
    "link",
    "disclosure",
    "tab",
    "field",
    "textarea",
    "searchfield",
    "combobox",
    "cell",
    "row",
    "slider",
    "incrementor",
    "colorwell",
    "text",
    "image",
    "window",
    "group",
    "document",
    "terminal",
    "heading",
    "navigation",
    "main",
    "banner",
    "contentinfo",
    "complementary",
    "region",
    "form",
    "table",
    "list",
    "search",
    "other",
)
QUERY_ROLE_ALIASES = {
    "text_field": "field",
    "textbox": "field",
    "text_box": "field",
    "input": "field",
    "searchbox": "searchfield",
    "search_field": "searchfield",
    "menu_item": "menuitem",
    "list_item": "cell",
    "togglebutton": "button",
    "toggle_button": "button",
    "listbox": "list",
    "option": "row",
}
QUERY_STATES = {"enabled", "disabled", "focused", "selected", "checked", "expanded", "visible"}
QUERY_ACTIONS = {"press", "focus", "set_value", "increment", "decrement", "show_menu"}
QUERY_ERRORS = {"app_mismatch", "no_target_app", "ax_unavailable", "ax_timeout", "unsupported"}
QUERY_DEFAULTS = {
    "only_visible": True,
    "only_interactive": True,
    "max_depth": 24,
    "max_results": 40,
    "timeout_ms": 700,
}


def normalize_query_filter(raw: dict | None) -> dict:
    """Validate a `query_ui` filter and fill defaults. Raises ValueError.

    The result is exactly what goes on the wire as `ax.query` filter fields.
    """
    raw = dict(raw or {})
    unknown = set(raw) - {
        "app_name",
        "roles",
        "text_contains",
        "text_contains_any",
        "outline",
        "within",
        "only_visible",
        "only_interactive",
        "max_depth",
        "max_results",
        "timeout_ms",
    }
    if unknown:
        raise ValueError(f"unknown query_ui filter fields: {', '.join(sorted(unknown))}")
    out: dict[str, Any] = {}
    app_name = raw.get("app_name")
    if app_name is not None:
        if not isinstance(app_name, str) or not 1 <= len(app_name.strip()) <= 256:
            raise ValueError("app_name must be a string of 1-256 chars")
        out["app_name"] = app_name.strip()
    roles = raw.get("roles")
    if roles is not None:
        if not isinstance(roles, (list, tuple)) or not roles:
            raise ValueError("roles must be a non-empty list")
        norm = []
        for role in roles:
            r = QUERY_ROLE_ALIASES.get(str(role).lower(), str(role).lower())
            if r not in QUERY_ROLES:
                raise ValueError(f"unknown role {role!r}; roles are: {', '.join(QUERY_ROLES)}")
            if r not in norm:
                norm.append(r)
        out["roles"] = norm
    text = raw.get("text_contains")
    if text is not None:
        if not isinstance(text, str) or not 1 <= len(text.strip()) <= MAX_TEXT:
            raise ValueError(f"text_contains must be a string of 1-{MAX_TEXT} chars")
        out["text_contains"] = text.strip()
    any_text = raw.get("text_contains_any")
    if any_text is not None:
        if (
            not isinstance(any_text, (list, tuple))
            or not 1 <= len(any_text) <= 8
            or any(not isinstance(t, str) or not 1 <= len(t.strip()) <= 80 for t in any_text)
        ):
            raise ValueError("text_contains_any must be 1-8 strings of 1-80 chars")
        out["text_contains_any"] = [t.strip() for t in any_text]
    if raw.get("outline") is not None:
        if not isinstance(raw["outline"], bool):
            raise ValueError("outline must be a boolean")
        out["outline"] = raw["outline"]
    if raw.get("within") is not None:
        if not isinstance(raw["within"], str) or not 1 <= len(raw["within"].strip()) <= 80:
            raise ValueError("within must be a string of 1-80 chars")
        out["within"] = raw["within"].strip()
    for key in ("only_visible", "only_interactive"):
        value = raw.get(key, QUERY_DEFAULTS[key])
        if not isinstance(value, bool):
            raise ValueError(f"{key} must be a boolean")
        out[key] = value
    if ("text_contains" in out or "text_contains_any" in out) and "only_interactive" not in raw:
        # Searching for text means searching labels, headings and cells too,
        # not only controls: `query_ui text="Born"` must find the infobox
        # cell without the planner remembering to add `all`. An explicit
        # only_interactive still wins.
        out["only_interactive"] = False
    roles_out = out.get("roles") or []
    non_interactive = {"heading","text","image","window","group","document","terminal","navigation","main","banner","contentinfo","complementary","region","form","table","list","search","cell","row","other"}
    if roles_out and all(r in non_interactive for r in roles_out) and "only_interactive" not in raw:
        out["only_interactive"] = False
    if "heading" in roles_out and "only_visible" not in raw:
        out["only_visible"] = False
    if out.get("outline") and "only_visible" not in raw:
        # Full-page outline: headings and landmarks below the fold are the
        # value, so do not viewport-limit outline by default.
        out["only_visible"] = False
    if out.get("outline") and "max_results" not in raw:
        raw = {**raw, "max_results": 40}
    for key, lo, hi in (("max_depth", 1, 32), ("max_results", 1, MAX_ELEMENTS), ("timeout_ms", 50, 5000)):
        value = raw.get(key, QUERY_DEFAULTS[key])
        if type(value) is not int or not lo <= value <= hi:
            raise ValueError(f"{key} must be an integer {lo}-{hi}")
        out[key] = value
    return out


def query_error_result(error: str) -> dict:
    """A brain-synthesized `query_ui_result` for when no query ran."""
    return {
        "app_name": None,
        "elements": [],
        "elapsed_ms": 0.0,
        "truncated": False,
        "fallback_recommended": True,
        "error": error,
    }


def parse_query_result(data: dict, filt: dict) -> dict:
    """Clean an `ax.result` filtered answer into a `query_ui_result`.

    App text is untrusted: names/values are one-line capped, roles/states/
    actions must be in the protocol enums, bounds must be sane, and matches
    outside the frame are dropped when only_visible was asked for. Raises
    ValueError when the answer is malformed.
    """
    matches = data.get("matches")
    if not isinstance(matches, list) or len(matches) > MAX_ELEMENTS:
        raise ValueError("invalid query matches")
    frame = data.get("frame")
    fw = fh = None
    if isinstance(frame, list) and len(frame) == 2 and all(_int(v) is not None and v > 0 for v in frame):
        fw, fh = frame
    roles = set(QUERY_ROLES) if filt.get("outline") else set(filt.get("roles") or QUERY_ROLES)
    if "field" in roles:
        roles.add("searchfield")
    out = []
    seen: set[int] = set()
    for m in matches:
        if not isinstance(m, dict):
            raise ValueError("invalid query match")
        mid, role = _int(m.get("id")), m.get("role")
        bounds = m.get("bounds")
        if mid is None or mid < 1 or mid in seen or role not in QUERY_ROLES or role not in roles:
            continue
        if not (isinstance(bounds, list) and len(bounds) == 4 and all(_int(v) is not None for v in bounds)):
            continue
        x, y, w, h = bounds
        if w <= 0 or h <= 0:
            continue
        if filt.get("only_visible") and not filt.get("outline") and fw and not (0 <= x + w // 2 < fw and 0 <= y + h // 2 < fh):
            continue  # not on the frame: the model cannot act on it
        states = [s for s in m.get("states") or [] if s in QUERY_STATES]
        actions = [a for a in m.get("supported_actions") or [] if a in QUERY_ACTIONS]
        el: dict[str, Any] = {
            "id": mid,
            "role": role,
            "bounds": [x, y, w, h],
            "states": states or ["enabled"],
            "supported_actions": actions,
        }
        # Safety context, as on the element table: the gate reads dialog,
        # ancestor, help, label and placeholder around a match, so a click
        # on "OK" in a delete dialog is classified by the dialog's text.
        for key in ("name", "label", "placeholder", "help", "ancestor", "dialog", "value", "summary"):
            v = _clean_text(m.get(key))
            if v:
                el[key] = v[:120] if key == "summary" else v
        depth = _int(m.get("depth"))
        if depth is not None and 0 <= depth <= 32:
            el["depth"] = depth
        seen.add(mid)
        out.append(el)
        if len(out) >= filt.get("max_results", QUERY_DEFAULTS["max_results"]):
            break
    elapsed = data.get("elapsed_ms")
    result: dict[str, Any] = {
        "app_name": _clean_text(data.get("app")),
        "elements": out,
        "elapsed_ms": float(elapsed) if isinstance(elapsed, (int, float)) and elapsed >= 0 else 0.0,
        "truncated": data.get("truncated") is True or len(out) < len(matches),
        "fallback_recommended": data.get("fallback_recommended") is True,
    }
    if fw:
        result["frame"] = [fw, fh]
    error = data.get("error")
    if error in QUERY_ERRORS:
        result["error"] = error
        result["fallback_recommended"] = True
    return result


def query_header(result: dict, label: str = "query") -> str:
    """One-line cost report heading a query result, so the planner sees
    what the query actually cost and can adapt (drill in, or switch to a
    screenshot): `-- query outline: 40 matches in 812 ms, truncated --`.
    Counts and timing only, never element names, so it is log-safe."""
    n = len(result.get("elements") or [])
    elapsed = result.get("elapsed_ms") or 0
    when = f"{elapsed / 1000:.1f} s" if elapsed >= 1000 else f"{elapsed:.0f} ms"
    bits = [f"{n} match" if n == 1 else f"{n} matches", f"in {when}"]
    if result.get("truncated"):
        bits.append("truncated")
    return f"-- {label}: {', '.join(bits)} --"


def query_lines(result: dict, space: str = "pixels") -> list[str]:
    """Compact prompt lines for query matches: `#2 button "Search" @734,144`."""
    frame = result.get("frame") or [0, 0]
    out = []
    for el in result.get("elements", []):
        x, y, w, h = el["bounds"]
        cx, cy = x + w // 2, y + h // 2
        if space == "norm1000" and frame[0] and frame[1]:
            cx, cy = round(cx * 1000 / frame[0]), round(cy * 1000 / frame[1])
        line = "  " * el.get("depth", 0) + f"#{el['id']} {el['role']}"
        if el.get("name"):
            line += " " + quote(el["name"][:PROMPT_VALUE_CHARS])
        if el.get("value") and el["value"] != el.get("name"):
            line += " = " + quote(el["value"][:PROMPT_VALUE_CHARS])
        for state in ("disabled", "checked", "selected", "focused", "expanded"):
            if state in el.get("states", []):
                line += f" ({state})"
        if not el.get("name") and el.get("ancestor"):
            line += f" in {quote(el['ancestor'][:PROMPT_VALUE_CHARS])}"
        if el.get("dialog"):
            line += f" in dialog {quote(el['dialog'][:PROMPT_VALUE_CHARS])}"
        if el.get("summary"):
            line += f" ({el['summary'][:50]})"
        if el["role"] in {"heading","text","navigation","main","document","region","banner","contentinfo","complementary","search","list","table","form","group","window"}:
            out.append(line)
        else:
            out.append(f"{line} @{cx},{cy}")
    return out


ACTIONABLE = {
    "AXButton",
    "AXCheckBox",
    "AXRadioButton",
    "AXMenuItem",
    "AXMenuButton",
    "AXPopUpButton",
    "AXLink",
    "AXDisclosureTriangle",
    "AXTab",
    "AXTextField",
    "AXTextArea",
    "AXSearchField",
    "AXComboBox",
    "AXCell",
    "AXRow",
    "AXSlider",
    "AXIncrementor",
    "AXColorWell",
}


def _printable_chars(text: str) -> Iterator[str]:
    for ch in text:
        if ch.isprintable():
            yield ch
        elif unicodedata.category(ch) != "Cf":
            yield " "


def _clean_text(v: Any) -> str | None:
    """One line of printable text, capped; None when empty or not a string.
    Format characters (zero-width space and joiners, soft hyphen, direction
    marks) are dropped rather than spaced, so "Se\u200bnd" reads as Send for
    the safety gate instead of "Se nd"."""
    if not isinstance(v, str):
        return None
    # Format characters are never printable. A printable label still needs
    # its spaces collapsed before applying the length cap.
    if not v.isprintable():
        v = "".join(_printable_chars(v))
    return " ".join(v.split())[:MAX_TEXT] or None


def _int(v: Any) -> int | None:
    return v if type(v) is int and -(2**31) <= v < 2**31 else None


@dataclass
class ElementTable:
    table: str  # the client's id for this table; element commands carry it back
    frame_seq: int
    width: int  # the frame size the rects are in
    height: int
    elements: dict[int, dict]
    truncated: bool = False
    t: float = field(default_factory=time.monotonic)

    def get(self, n: int) -> dict | None:
        return self.elements.get(n)

    def __len__(self) -> int:
        return len(self.elements)

    def fits(self, width: int, height: int) -> bool:
        return (self.width, self.height) == (width, height)

    def lines(self, space: str = "pixels", limit: int = MAX_ELEMENTS) -> list[str]:
        """Compact prompt lines: `#2 button "Search" @734,144`.

        The point is the element's centre in the coordinate space the model
        writes (pixels or the 0-1000 grid), so it can match ids to the image.
        """
        out = []
        for n, el in list(self.elements.items())[:limit]:
            cx, cy = el["x"] + el["w"] // 2, el["y"] + el["h"] // 2
            if space == "norm1000":
                cx, cy = round(cx * 1000 / max(1, self.width)), round(cy * 1000 / max(1, self.height))
            name = element_name(el)
            line = f"#{n} {element_role(el)}"
            if name:
                line += " " + quote(name[:PROMPT_VALUE_CHARS])
            value = el.get("value")
            if value and value != name:
                line += " = " + quote(value[:PROMPT_VALUE_CHARS])
            if el.get("enabled") is False:
                line += " (disabled)"
            if el.get("layer"):
                line += f" (in open {el['layer']})"
            out.append(f"{line} @{cx},{cy}")
        return out

    def state_text(self, limit: int = 40) -> str:
        """Names and values for a decision question ("App state ...")."""
        parts = []
        for el in list(self.elements.values())[:limit]:
            name, value = element_name(el), el.get("value")
            if not (name or value):
                continue
            s = f"{element_role(el)} {quote(name[:40])}" if name else element_role(el)
            if value and value != name:
                s += f" = {quote(value[:PROMPT_VALUE_CHARS])}"
            parts.append(s)
        return "; ".join(parts)


def parse_table(data: dict) -> ElementTable:
    """Validate an `ax.elements` payload. Raises ValueError when malformed.

    Keeps elements whose centre lies inside the frame and caps the table at
    MAX_ELEMENTS in the client's order (actionable and enabled first).
    """
    table, seq, frame, els = data.get("table"), data.get("frame_seq"), data.get("frame"), data.get("elements")
    if not (isinstance(table, str) and 0 < len(table) <= 64 and table.isprintable()):
        raise ValueError("invalid element table id")
    if _int(seq) is None or seq < 0:
        raise ValueError("invalid element table frame_seq")
    if not (isinstance(frame, list) and len(frame) == 2 and all(_int(v) is not None and v > 0 for v in frame)):
        raise ValueError("invalid element table frame size")
    if not isinstance(els, list) or len(els) > MAX_WIRE_ELEMENTS:
        raise ValueError("invalid or oversized element list")
    w, h = frame
    out: dict[int, dict] = {}
    seen: set[int] = set()
    for e in els:
        if not isinstance(e, dict):
            raise ValueError("invalid element")
        n, role = _int(e.get("n")), _clean_text(e.get("role"))
        box = [_int(e.get(k)) for k in ("x", "y", "w", "h")]
        if n is None or n < 1 or role is None or None in box or n in seen:
            raise ValueError("invalid element")
        seen.add(n)
        x, y, ew, eh = box
        if ew <= 0 or eh <= 0 or not (0 <= x + ew // 2 < w and 0 <= y + eh // 2 < h):
            continue  # not on the frame: the model cannot see it, so it does not get it
        el: dict[str, Any] = {"role": role[:64], "x": x, "y": y, "w": ew, "h": eh}
        for k in TEXT_KEYS:
            v = _clean_text(e.get(k))
            if v:
                el[k] = v
        if e.get("enabled") is False:
            el["enabled"] = False
        if e.get("layer") in LAYERS:
            el["layer"] = e["layer"]
        out[n] = el
        if len(out) >= MAX_ELEMENTS:
            break
    capped = len(out) >= MAX_ELEMENTS and len(els) > len(out)
    return ElementTable(table, seq, w, h, out, truncated=data.get("truncated") is True or capped)


class ElementStore:
    """The newest table from the client, and a way to wait for one that
    matches a frame (the client reads AX right after it sends the frame)."""

    def __init__(self) -> None:
        self.latest: ElementTable | None = None
        self._changed = asyncio.Event()  # frame updates, including unchanged tables
        self._replaced = asyncio.Event()  # Live lookups wait for new contents only
        self.received = 0

    def put(self, table: ElementTable) -> None:
        self.latest = table
        self.received += 1
        self._changed.set()
        self._replaced.set()

    def receive(self, data: dict) -> None:
        """An `ax.elements` payload: a full table, or `unchanged: true` saying
        the table it names still holds for a newer frame."""
        if data.get("unchanged") is True:
            t, seq, frame = self.latest, data.get("frame_seq"), data.get("frame")
            if (
                t is not None
                and data.get("table") == t.table
                and _int(seq) is not None
                and frame == [t.width, t.height]
            ):
                t.frame_seq = max(t.frame_seq, seq)
                self.received += 1
                self._changed.set()
            return
        self.put(parse_table(data))

    def clear(self) -> None:
        self.latest = None

    def for_frame(self, width: int, height: int) -> ElementTable | None:
        t = self.latest
        return t if t is not None and t.fits(width, height) else None

    async def next_table(self, previous: ElementTable | None) -> ElementTable:
        """Wait for new contents. An `unchanged` update only advances frame_seq."""
        while self.latest is None or self.latest is previous:
            self._replaced.clear()
            await self._replaced.wait()
        return self.latest

    async def wait_for(self, seq: int, width: int, height: int, timeout: float = 0.3) -> ElementTable | None:
        """The newest table for this frame size, waiting (bounded) for one
        read at or after frame `seq` when the newest is older."""
        loop = asyncio.get_running_loop()
        end = loop.time() + timeout
        while True:
            t = self.latest
            if t is not None and t.frame_seq >= seq:
                break
            left = end - loop.time()
            if left <= 0 or self.received == 0:
                break
            self._changed.clear()
            try:
                async with asyncio.timeout(left):  # not wait_for: see tests/test_no_wait_for.py
                    await self._changed.wait()
            except TimeoutError:
                break
        return self.for_frame(width, height)
