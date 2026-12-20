"""Code mode v1: a TypeScript-shaped recipe surface over `query_ui`.

The planner may emit one flat block instead of one command line per turn:

    recipe
    await set(field("Name"), "Dana Levi");
    await select(combobox("Country"), "Israel");
    await assert(closed(combobox("Country")));
    report("done");
    end

This is deliberately *not* a TypeScript interpreter. The surface borrows
the shape models already write fluently (call expressions, string
literals, `await`, semicolons, `//` comments) but the grammar is a
closed list of verbs over role+name selectors: no variables, loops,
conditionals, imports, operators or property access. Anything outside
the grammar is rejected with a message naming what is allowed, before
any step runs, so a recipe is a bounded, fully inspectable plan (at
most MAX_STEPS steps) rather than code the brain executes blind.

Why not embed a real JS engine (QuickJS) now? That is the honest
long-term shape if code mode proves out, but it is a new dependency and
a sandboxing decision for the maintainer; v1 adds neither. Why not a
flat line DSL? Because the planner already writes this call shape
reliably, and the maintenance cost here is one small recursive-descent
parser over a closed AST, not a language. See
protocol/code-mode-spec.md for the trade-off and the upgrade path.

This module is pure: parsing, selector matching, assertion evaluation
and snapshot diffs over `query_ui` result elements. Execution (queries,
gated clicks/typing, timeouts) lives in brain/loop.py, which resolves
each selector fresh through the existing query machinery and acts
through the existing command path, so the Safety Gate sees every
mutation exactly as it would a planner-written line.
"""

from __future__ import annotations

import re
from dataclasses import dataclass

from .act.keys import parse_combo
from .commands import quote
from .elements import QUERY_ROLE_ALIASES, QUERY_ROLES

MAX_STEPS = 32
MAX_NAME_CHARS = 120
MAX_WITHIN_CHARS = 80
MAX_TEXT_CHARS = 2_000  # the type line's own cap (commands.MAX_TYPE_CHARS)
MAX_REPORT_CHARS = 500

# Selector helpers the planner writes -> protocol role. `textbox` and
# `searchbox` are the ARIA spellings models reach for; they canonicalize
# like query_ui role aliases do.
SELECTOR_HELPERS = {
    "field": "field",
    "textbox": "field",
    "textarea": "textarea",
    "searchfield": "searchfield",
    "searchbox": "searchfield",
    "combobox": "combobox",
    "listbox": "list",
    "checkbox": "checkbox",
    "radio": "radio",
    "button": "button",
    "link": "link",
    "tab": "tab",
}

VERBS = ("set", "select", "check", "uncheck", "choose", "press", "wait", "assert", "capture", "report")
ASSERTIONS = ("value", "checked", "unchecked", "closed", "open", "exists")

# Words that mean the planner tried to write a program, not a recipe.
# Named individually so the rejection teaches the boundary instead of
# failing as a generic parse error the model retries verbatim.
PROGRAM_WORDS = {
    "let",
    "const",
    "var",
    "function",
    "import",
    "export",
    "for",
    "while",
    "do",
    "if",
    "else",
    "return",
    "new",
    "class",
    "try",
    "catch",
    "switch",
    "throw",
    "typeof",
    "instanceof",
    "async",
    "yield",
    "delete",
    "void",
    "in",
    "of",
}

# Roles each mutating verb accepts, checked at parse time so a recipe
# that would act on the wrong kind of control fails before step one.
_VERB_ROLES = {
    "set": {"field", "textarea", "searchfield", "combobox"},
    "select": {"combobox", "list"},
    "check": {"checkbox"},
    "uncheck": {"checkbox"},
    "choose": {"radio"},
}


class RecipeError(ValueError):
    """A recipe outside the v1 grammar. The message is planner feedback."""


@dataclass(frozen=True)
class Selector:
    role: str
    name: str
    within: str | None = None

    def describe(self) -> str:
        helper = next((h for h, r in SELECTOR_HELPERS.items() if r == self.role), None)
        core = f"{helper}({quote(self.name)})" if helper else f"el({quote(self.role)}, {quote(self.name)})"
        return f"within({quote(self.within)}, {core})" if self.within else core

    def filter(self) -> dict:
        """The `query_ui` filter that resolves this selector: role plus a
        substring name search (the client matches name/label/placeholder/
        help/value), scoped to a named section when asked. Non-interactive
        roles must opt out of the interactive-only default or a heading
        selector could never resolve."""
        filt: dict = {"roles": [self.role], "text_contains": self.name, "max_results": 40}
        if self.within:
            filt["within"] = self.within
        if self.role in {"text", "heading", "image", "window", "group", "document", "region", "form", "table", "list"}:
            filt["only_interactive"] = False
        return filt


@dataclass(frozen=True)
class Assertion:
    kind: str  # one of ASSERTIONS
    selector: Selector
    expected: str | None = None  # value(...) only

    def describe(self) -> str:
        if self.kind == "value":
            return f"value({self.selector.describe()}, {quote(self.expected or '')})"
        return f"{self.kind}({self.selector.describe()})"


@dataclass(frozen=True)
class Step:
    verb: str  # one of VERBS
    selector: Selector | None = None
    text: str | None = None  # set/select value, press key, report text
    assertion: Assertion | None = None

    def describe(self) -> str:
        if self.verb == "assert" and self.assertion is not None:
            return f"assert({self.assertion.describe()})"
        if self.selector is not None and self.text is not None:
            return f"{self.verb}({self.selector.describe()}, {quote(self.text)})"
        if self.selector is not None:
            return f"{self.verb}({self.selector.describe()})"
        return f"{self.verb}({quote(self.text or '')})"


# ------------------------------------------------------------------ parser
@dataclass(frozen=True)
class _Token:
    kind: str  # ident | string | punct
    value: str
    line: int


_ESCAPES = {"n": "\n", "t": "\t", "r": "\r", '"': '"', "'": "'", "`": "`", "\\": "\\", "/": "/"}


def _tokenize(text: str) -> list[_Token]:
    tokens: list[_Token] = []
    i, line, n = 0, 1, len(text)
    while i < n:
        ch = text[i]
        if ch == "\n":
            line += 1
            i += 1
        elif ch.isspace():
            i += 1
        elif text.startswith("//", i):
            while i < n and text[i] != "\n":
                i += 1
        elif text.startswith("/*", i):
            end = text.find("*/", i + 2)
            if end < 0:
                raise RecipeError(f"line {line}: unterminated /* comment")
            line += text.count("\n", i, end)
            i = end + 2
        elif ch in "(),;":
            tokens.append(_Token("punct", ch, line))
            i += 1
        elif ch in "\"'`":
            value, i = _string(text, i, line)
            tokens.append(_Token("string", value, line))
        elif ch.isalpha() or ch in "_$":
            j = i
            while j < n and (text[j].isalnum() or text[j] in "_$"):
                j += 1
            tokens.append(_Token("ident", text[i:j], line))
            i = j
        else:
            raise RecipeError(
                f"line {line}: {ch!r} is not part of a recipe. Recipes have no variables, operators, "
                "objects, arrays or property access; write one await verb(...) step per line, "
                f"verbs: {', '.join(VERBS)}."
            )
    return tokens


def _string(text: str, i: int, line: int) -> tuple[str, int]:
    quote_ch = text[i]
    i += 1
    out: list[str] = []
    while i < len(text):
        ch = text[i]
        if ch == quote_ch:
            return "".join(out), i + 1
        if ch == "\n" and quote_ch != "`":
            break
        if quote_ch == "`" and text.startswith("${", i):
            raise RecipeError(
                f"line {line}: template interpolation is not part of a recipe (no variables); write the literal string."
            )
        if ch == "\\" and i + 1 < len(text):
            nxt = text[i + 1]
            if nxt == "u" and re.fullmatch(r"[0-9a-fA-F]{4}", text[i + 2 : i + 6]):
                out.append(chr(int(text[i + 2 : i + 6], 16)))
                i += 6
                continue
            out.append(_ESCAPES.get(nxt, nxt))
            i += 2
            continue
        out.append(ch)
        i += 1
    raise RecipeError(f"line {line}: unterminated string")


class _Parser:
    def __init__(self, tokens: list[_Token]):
        self.tokens = tokens
        self.pos = 0

    def peek(self) -> _Token | None:
        return self.tokens[self.pos] if self.pos < len(self.tokens) else None

    def next(self) -> _Token:
        tok = self.peek()
        if tok is None:
            raise RecipeError("recipe ends mid-step; finish the step, then write end on its own line")
        self.pos += 1
        return tok

    def expect_punct(self, punct: str, what: str) -> None:
        tok = self.next()
        if tok.kind != "punct" or tok.value != punct:
            raise RecipeError(f"line {tok.line}: expected {punct!r} {what}, got {tok.value!r}")

    def ident(self, what: str) -> _Token:
        tok = self.next()
        if tok.kind == "ident" and tok.value in PROGRAM_WORDS:
            raise RecipeError(
                f"line {tok.line}: {tok.value!r} is not part of a recipe. Code mode v1 has no variables, "
                "loops, conditionals or imports; write a flat list of await verb(...) steps, "
                "or use normal command lines."
            )
        if tok.kind != "ident":
            raise RecipeError(f"line {tok.line}: expected {what}, got {tok.value!r}")
        return tok

    def string(self, what: str, limit: int) -> str:
        tok = self.next()
        if tok.kind != "string":
            raise RecipeError(f"line {tok.line}: {what} must be a quoted string, got {tok.value!r}")
        if len(tok.value) > limit:
            raise RecipeError(f"line {tok.line}: {what} is longer than {limit} chars")
        return tok.value

    def name(self, what: str = "a selector name") -> str:
        value = self.string(what, MAX_NAME_CHARS)
        if not value.strip():
            raise RecipeError(f"{what} must not be empty")
        return value.strip()

    def selector(self) -> Selector:
        tok = self.ident('a selector like field("Name")')
        helper = tok.value
        if helper == "within":
            self.expect_punct("(", "after within")
            section = self.string("the within section", MAX_WITHIN_CHARS).strip()
            if not section:
                raise RecipeError(f"line {tok.line}: within section must not be empty")
            self.expect_punct(",", "between the section and the selector")
            inner = self.selector()
            self.expect_punct(")", "to close within(...)")
            if inner.within:
                raise RecipeError(f"line {tok.line}: within(...) does not nest")
            return Selector(inner.role, inner.name, within=section)
        if helper == "el":
            self.expect_punct("(", "after el")
            role = self.string("an el role", 40).strip().lower()
            role = QUERY_ROLE_ALIASES.get(role, role)
            if role not in QUERY_ROLES:
                raise RecipeError(f"line {tok.line}: unknown role {role!r}; roles are: {', '.join(QUERY_ROLES)}")
            self.expect_punct(",", "between the role and the name")
            name = self.name()
            self.expect_punct(")", "to close el(...)")
            return Selector(role, name)
        if helper not in SELECTOR_HELPERS:
            raise RecipeError(
                f"line {tok.line}: {helper!r} is not a selector. Selectors: "
                f'{", ".join(SELECTOR_HELPERS)}, el("role", "name"), within("section", selector).'
            )
        self.expect_punct("(", f"after {helper}")
        name = self.name()
        self.expect_punct(")", f"to close {helper}(...)")
        return Selector(SELECTOR_HELPERS[helper], name)

    def assertion(self) -> Assertion:
        tok = self.ident('an assertion like checked(checkbox("Newsletter"))')
        kind = tok.value
        if kind not in ASSERTIONS:
            raise RecipeError(
                f"line {tok.line}: {kind!r} is not an assertion. Assertions: "
                'value(selector, "text"), checked, unchecked, closed, open, exists (each over a selector).'
            )
        self.expect_punct("(", f"after {kind}")
        selector = self.selector()
        expected = None
        if kind == "value":
            self.expect_punct(",", "between the selector and the expected value")
            expected = self.string("the expected value", MAX_TEXT_CHARS)
        self.expect_punct(")", f"to close {kind}(...)")
        return Assertion(kind, selector, expected)

    def step(self) -> Step:
        tok = self.ident("a recipe verb")
        if tok.value == "await":  # optional, and repeatable in sloppy output
            return self.step()
        verb = tok.value
        if verb not in VERBS:
            raise RecipeError(
                f"line {tok.line}: {verb!r} is not a recipe verb. Verbs: {', '.join(VERBS)} "
                "(one await verb(...) step per line)."
            )
        self.expect_punct("(", f"after {verb}")
        if verb == "assert":
            step = Step(verb, assertion=self.assertion())
        elif verb == "report":
            nxt = self.peek()
            if nxt is not None and nxt.kind == "ident" and nxt.value == "capture":
                self.next()
                self.expect_punct("(", "after capture")
                step = Step("capture", selector=self.selector())
                self.expect_punct(")", "to close capture(...)")
            else:
                text = self.string("the report text", MAX_REPORT_CHARS)
                step = Step(verb, text=text)
        elif verb == "press":
            nxt = self.peek()
            if nxt is not None and nxt.kind == "string":
                key = self.string("a key name", 40)
                if parse_combo(key) is None:
                    raise RecipeError(
                        f'line {tok.line}: unknown key {key!r}; write press("Enter"), press("Escape"), '
                        'press("ctrl+a"), or press(button("Save")).'
                    )
                step = Step(verb, text=key)
            else:
                step = Step(verb, selector=self.selector())
        elif verb in ("set", "select"):
            selector = self.selector()
            self.expect_punct(",", "between the selector and the value")
            limit = MAX_TEXT_CHARS if verb == "set" else MAX_NAME_CHARS
            text = self.string(f"the {verb} value", limit)
            step = Step(verb, selector=selector, text=text)
        else:  # check, uncheck, choose, wait, capture
            step = Step(verb, selector=self.selector())
        self.expect_punct(")", f"to close {verb}(...)")
        roles = _VERB_ROLES.get(verb)
        if roles is not None and step.selector is not None and step.selector.role not in roles:
            raise RecipeError(
                f"line {tok.line}: {verb} takes {' or '.join(sorted(roles))}, not {step.selector.describe()}."
            )
        return step


def parse_recipe(text: str) -> list[Step]:
    """Parse the lines between `recipe` and `end` into a closed AST.

    Tolerant of `//` and `/* */` comments, optional `await`, optional
    semicolons and blank lines; strict about everything else. Raises
    RecipeError with planner-facing feedback; nothing runs on error.
    """
    parser = _Parser(_tokenize(text))
    steps: list[Step] = []
    while parser.peek() is not None:
        tok = parser.peek()
        if tok is not None and tok.kind == "punct" and tok.value == ";":
            parser.next()
            continue
        steps.append(parser.step())
        if len(steps) > MAX_STEPS:
            raise RecipeError(
                f"a recipe holds at most {MAX_STEPS} steps; split it and check the result between recipes."
            )
    if not steps:
        raise RecipeError("the recipe block is empty; write await verb(...) steps between recipe and end")
    return steps


# ------------------------------------------------------- matching and state
def _norm(text: str) -> str:
    """Name comparison form: casefolded, whitespace-collapsed, and the
    label decorations forms add (`Name:`, `Name *`) stripped."""
    return " ".join(text.casefold().split()).strip(" :*")


def element_names(el: dict) -> list[str]:
    return [v for k in ("name", "label", "placeholder", "help") if isinstance((v := el.get(k)), str) and v.strip()]


def describe_element(el: dict) -> str:
    """`field "Name" = "Dana" (focused) @320,200` for candidates/feedback.
    App text is untrusted and capped; this goes to the planner, not logs."""
    names = element_names(el)
    out = str(el.get("role") or "element")
    if names:
        out += f" {quote(names[0][:80])}"
    value = el.get("value")
    if isinstance(value, str) and value and value not in names:
        out += f" = {quote(value[:80])}"
    states = [s for s in ("disabled", "checked", "selected", "expanded", "focused") if s in (el.get("states") or [])]
    if states:
        out += f" ({', '.join(states)})"
    bounds = el.get("bounds")
    if isinstance(bounds, (list, tuple)) and len(bounds) == 4:
        out += f" @{bounds[0] + bounds[2] // 2},{bounds[1] + bounds[3] // 2}"
    return out


def rank_name(el: dict, wanted: str) -> int | None:
    """0 exact, 1 prefix, 2 contains, None no match, over every name the
    element goes by. Exact beats prefix beats contains, so `field("Name")`
    prefers the Name field over "Name of spouse" over "Full name"."""
    wanted = _norm(wanted)
    best: int | None = None
    for name in element_names(el):
        got = _norm(name)
        if got == wanted:
            return 0
        if got.startswith(wanted):
            best = 1 if best is None else min(best, 1)
        elif wanted in got:
            best = 2 if best is None else min(best, 2)
    return best


def match_selector(
    elements: list[dict], selector: Selector, *, actionable: bool = True
) -> tuple[dict | None, str | None]:
    """Resolve a selector against query elements: (element, None) or
    (None, why). A tie at the best rank is ambiguity and fails with the
    candidates named, exact ties included: acting on a guess between two
    same-named controls is how the wrong record gets edited. Disabled
    elements do not resolve for acting verbs."""
    wanted = _norm(selector.name)
    ranked: list[tuple[int, dict]] = []
    for el in elements:
        if el.get("role") != selector.role:
            continue
        if actionable and "disabled" in (el.get("states") or []):
            continue
        rank = rank_name(el, _norm(wanted))
        if rank is not None:
            ranked.append((rank, el))
    if not ranked:
        seen = [describe_element(el) for el in elements if el.get("role") == selector.role][:6]
        why = f"no {selector.describe()} found"
        if seen:
            why += "; same-role elements seen: " + "; ".join(seen)
        return None, why
    best = min(rank for rank, _el in ranked)
    tied = [el for rank, el in ranked if rank == best]
    if len(tied) > 1:
        kind = "exact" if best == 0 else "best"
        cands = "; ".join(describe_element(el) for el in tied[:6])
        return None, (
            f"{selector.describe()} is ambiguous: {len(tied)} {kind} matches ({cands}). "
            'Narrow it with within("section", ...) or a longer name.'
        )
    return tied[0], None


def is_checked(el: dict) -> bool:
    states = el.get("states") or []
    return "checked" in states or "selected" in states


def is_open(el: dict) -> bool:
    return "expanded" in (el.get("states") or [])


def evaluate_assertion(assertion: Assertion, elements: list[dict]) -> tuple[bool, str]:
    """(passed, detail). `exists` passes on any match, ambiguous or not;
    the rest resolve one element (disabled included: a disabled checked
    box is still checked) and compare its reported state."""
    selector = assertion.selector
    if assertion.kind == "exists":
        wanted = _norm(selector.name)
        found = [el for el in elements if el.get("role") == selector.role and rank_name(el, _norm(wanted)) is not None]
        if found:
            return True, f"exists: {describe_element(found[0])}"
        return False, f"exists failed: no {selector.describe()} in the query result"
    el, why = match_selector(elements, selector, actionable=False)
    if el is None:
        return False, f"{assertion.describe()} failed: {why}"
    if assertion.kind == "value":
        got = el.get("value")
        got = got if isinstance(got, str) else ""
        if " ".join(got.split()) == " ".join((assertion.expected or "").split()):
            return True, f"value is {quote(got[:80])} on {describe_element(el)}"
        return False, (
            f"value failed: {describe_element(el)} holds {quote(got[:80])}, "
            f"expected {quote((assertion.expected or '')[:80])}"
        )
    if assertion.kind == "checked":
        return (
            (True, f"checked: {describe_element(el)}")
            if is_checked(el)
            else (
                False,
                f"checked failed: {describe_element(el)} is not checked",
            )
        )
    if assertion.kind == "unchecked":
        return (
            (False, f"unchecked failed: {describe_element(el)} is checked")
            if is_checked(el)
            else (
                True,
                f"unchecked: {describe_element(el)}",
            )
        )
    if assertion.kind == "open":
        return (
            (True, f"open: {describe_element(el)}")
            if is_open(el)
            else (
                False,
                f"open failed: {describe_element(el)} is not expanded (no open popup reported)",
            )
        )
    # closed
    return (
        (False, f"closed failed: {describe_element(el)} is still expanded")
        if is_open(el)
        else (
            True,
            f"closed: {describe_element(el)}",
        )
    )


# -------------------------------------------------------------------- diff
@dataclass(frozen=True)
class _State:
    label: str
    value: str
    checked: bool
    expanded: bool
    focused: bool


def snapshot(elements: list[dict]) -> dict[tuple[str, str, int], _State]:
    """Identity-keyed element states for diffing. Identity is role +
    normalized name + occurrence among same-named siblings (bounds move
    on scroll and popup open, so they cannot be identity). Unnamed
    elements are skipped: they cannot be named in a diff anyway."""
    counts: dict[tuple[str, str], int] = {}
    out: dict[tuple[str, str, int], _State] = {}
    for el in elements:
        names = element_names(el)
        if not names:
            continue
        role = str(el.get("role") or "element")
        key2 = (role, _norm(names[0]))
        occurrence = counts.get(key2, 0)
        counts[key2] = occurrence + 1
        value = el.get("value")
        out[(role, key2[1], occurrence)] = _State(
            label=f"{role} {quote(names[0][:60])}",
            value=value if isinstance(value, str) else "",
            checked=is_checked(el),
            expanded=is_open(el),
            focused="focused" in (el.get("states") or []),
        )
    return out


def diff_snapshots(before: dict, after: dict, *, limit: int = 12) -> list[str]:
    """Human diff lines: value/checked/opened/closed/focus changes, then
    appeared/disappeared. This is the planner's screenshot-free evidence
    that a step did what it meant, and its diagnosis when one did not."""
    lines: list[str] = []
    for key, old in before.items():
        new = after.get(key)
        if new is None:
            lines.append(f"disappeared: {old.label}")
            continue
        if old.value != new.value:
            lines.append(f"value: {new.label} {quote(old.value[:60])} -> {quote(new.value[:60])}")
        if old.checked != new.checked:
            lines.append(f"{'checked' if new.checked else 'unchecked'}: {new.label}")
        if old.expanded != new.expanded:
            lines.append(f"{'opened' if new.expanded else 'closed'}: {new.label}")
        if old.focused != new.focused and new.focused:
            lines.append(f"focus: {new.label}")
    for key, new in after.items():
        if key not in before:
            lines.append(f"appeared: {new.label}" + (f" = {quote(new.value[:60])}" if new.value else ""))
    if len(lines) > limit:
        lines = lines[:limit] + [f"+{len(lines) - limit} more changes"]
    return lines
