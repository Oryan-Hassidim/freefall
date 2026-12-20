"""Code mode v1 (`recipe` blocks): the TS-shaped parser, selector
matching, snapshot diffs, assertions, and a full form recipe executed
by the Brain against a fake accessibility tree (no screenshot, Safety
Gate live per mutation). See protocol/code-mode-spec.md."""

import asyncio
import copy

import pytest

from freefall.act.events import HeldState
from freefall.act.executor import ExecResult
from freefall.brain import Brain, BrainConfig
from freefall.brain import loop as loop_mod
from freefall.brain.loop import _redact_query_text
from freefall.brain.prompt import RECIPE_PROMPT
from freefall.capture.ring import FrameRing
from freefall.clock import SessionClock
from freefall.decide.fake import FakeDecider
from freefall.providers.fake import FakeProvider
from freefall.recipe import (
    RecipeError,
    Selector,
    diff_snapshots,
    evaluate_assertion,
    match_selector,
    parse_recipe,
    snapshot,
)
from freefall.safety.gate import SafetyGate
from freefall.safety.killswitch import KillSwitch
from freefall.types import DisplayGeometry, Frame

DISPLAY = DisplayGeometry(1, 0, 0, 1512, 982, 2.0)

FORM_RECIPE = """recipe
await set(field("Name"), "Dana Levi");
await select(combobox("Country"), "Israel");
await assert(closed(combobox("Country")));
await check(checkbox("Newsletter"));
await choose(radio("Pro"));
await assert(value(field("Name"), "Dana Levi"));
await assert(checked(checkbox("Newsletter")));
await assert(unchecked(checkbox("Terms")));
report("done");
end
"""


def el(role, name, bounds, value=None, states=("enabled",)):
    out = {"role": role, "name": name, "bounds": list(bounds), "states": list(states)}
    if value is not None:
        out["value"] = value
    return out


# ------------------------------------------------------------------ parser
def test_parse_form_recipe():
    steps = parse_recipe("\n".join(FORM_RECIPE.splitlines()[1:-1]))
    assert [s.verb for s in steps] == [
        "set",
        "select",
        "assert",
        "check",
        "choose",
        "assert",
        "assert",
        "assert",
        "report",
    ]
    assert steps[0].selector == Selector("field", "Name") and steps[0].text == "Dana Levi"
    assert steps[2].assertion.kind == "closed"
    assert steps[5].assertion.expected == "Dana Levi"


def test_parse_tolerates_comments_semicolons_and_missing_await():
    steps = parse_recipe(
        """
        // fill the form
        set(field('Name'), 'Dana')   /* no await, no semicolon */
        check(checkbox("Newsletter"));
        press("Escape");
        capture(within("Billing", el("cell", "Total")));
        wait(textbox("Email"));
        """
    )
    assert [s.verb for s in steps] == ["set", "check", "press", "capture", "wait"]
    assert steps[2].text == "Escape"
    assert steps[3].selector == Selector("cell", "Total", within="Billing")
    assert steps[4].selector.role == "field"  # textbox canonicalizes


@pytest.mark.parametrize(
    "source, fragment",
    [
        ('let name = "Dana";', "no variables"),
        ('import { set } from "freefall";', "no variables"),
        ('for (const x of items) { check(checkbox("A")); }', "no variables"),
        ('if (ready) { press(button("Save")); }', "no variables"),
        ('await set(field("Name"), `Dana ${last}`);', "no variables"),
        ('await click(button("Save"));', "not a recipe verb"),
        ('await press(textboxx("Name"));', "not a selector"),
        ('await press(el("widget", "Name"));', "unknown role"),
        ('await set(button("Save"), "x");', "set takes"),
        ('await select(field("Country"), "Israel");', "select takes combobox"),
        ('await assert(visible(field("Name")));', "not an assertion"),
        ('await press("Frobnicate");', "unknown key"),
        ("", "empty"),
        ('await set(field("Name"), "Dana");\n' * 33, "at most 32 steps"),
    ],
)
def test_parse_rejects_programs_and_unknowns(source, fragment):
    with pytest.raises(RecipeError, match=fragment):
        parse_recipe(source)


# ---------------------------------------------------------------- matching
def test_match_exact_beats_prefix_beats_contains():
    elements = [
        el("field", "Full name", [0, 0, 100, 20]),
        el("field", "Name of spouse", [0, 30, 100, 20]),
        el("field", "Name:", [0, 60, 100, 20]),
    ]
    found, why = match_selector(elements, Selector("field", "Name"))
    assert why is None and found["name"] == "Name:"  # label decoration stripped
    found, _ = match_selector(elements[:2], Selector("field", "Name"))
    assert found["name"] == "Name of spouse"


def test_match_ambiguity_fails_with_candidates():
    elements = [
        el("field", "Email", [0, 0, 100, 20], value="a@example.com"),
        el("field", "Email", [0, 30, 100, 20], value="b@example.com"),
    ]
    found, why = match_selector(elements, Selector("field", "Email"))
    assert found is None and "ambiguous: 2 exact matches" in why
    assert "a@example.com" in why and "b@example.com" in why and "within" in why


def test_match_skips_disabled_for_acting():
    elements = [el("checkbox", "Terms", [0, 0, 20, 20], states=("disabled",))]
    found, why = match_selector(elements, Selector("checkbox", "Terms"))
    assert found is None and "no checkbox" in why
    found, _ = match_selector(elements, Selector("checkbox", "Terms"), actionable=False)
    assert found is not None


# -------------------------------------------------------------------- diff
def test_diff_reports_value_checked_opened_closed_focus_and_presence():
    before = snapshot(
        [
            el("field", "Name", [0, 0, 100, 20], value=""),
            el("checkbox", "Newsletter", [0, 30, 20, 20]),
            el("combobox", "Country", [0, 60, 100, 20], value="", states=("enabled", "expanded")),
            el("button", "Save", [0, 90, 80, 20]),
        ]
    )
    after = snapshot(
        [
            el("field", "Name", [0, 0, 100, 20], value="Dana", states=("enabled", "focused")),
            el("checkbox", "Newsletter", [0, 30, 20, 20], states=("enabled", "checked")),
            el("combobox", "Country", [0, 60, 100, 20], value="Israel"),
            el("menuitem", "Israel", [0, 90, 100, 20]),
        ]
    )
    lines = diff_snapshots(before, after)
    assert 'value: field "Name" "" -> "Dana"' in lines
    assert 'checked: checkbox "Newsletter"' in lines
    assert 'closed: combobox "Country"' in lines
    assert 'focus: field "Name"' in lines
    assert 'disappeared: button "Save"' in lines
    assert 'appeared: menuitem "Israel"' in lines
    opened = diff_snapshots(after, before)
    assert 'opened: combobox "Country"' in opened and 'unchecked: checkbox "Newsletter"' in opened


# --------------------------------------------------------------- assertions
def test_assertions_pass_and_fail_with_state():
    elements = [
        el("field", "Name", [0, 0, 100, 20], value="Dana Levi"),
        el("checkbox", "Newsletter", [0, 30, 20, 20], states=("enabled", "checked")),
        el("combobox", "Country", [0, 60, 100, 20], value="Israel", states=("enabled", "expanded")),
    ]
    cases = [
        ('assert(value(field("Name"), "Dana Levi"));', True),
        ('assert(value(field("Name"), "Dana"));', False),
        ('assert(checked(checkbox("Newsletter")));', True),
        ('assert(unchecked(checkbox("Newsletter")));', False),
        ('assert(open(combobox("Country")));', True),
        ('assert(closed(combobox("Country")));', False),
        ('assert(exists(field("Name")));', True),
        ('assert(exists(field("Missing")));', False),
    ]
    for source, want in cases:
        assertion = parse_recipe(source)[0].assertion
        ok, detail = evaluate_assertion(assertion, elements)
        assert ok is want, (source, detail)
        assert detail  # every verdict names the state it saw


def test_recipe_prompt_and_log_redaction():
    assert "recipe" in RECIPE_PROMPT and 'await assert(closed(combobox("Country")));' in RECIPE_PROMPT
    assert "no variables, loops, conditionals or imports" in RECIPE_PROMPT
    logged = _redact_query_text(FORM_RECIPE)
    assert "Dana Levi" not in logged and "Israel" not in logged and "<redacted>" in logged
    feedback = 'recipe result: FAILED\nstep 1 set(field("Name"), "Dana Levi"): ok'
    assert "Dana Levi" not in _redact_query_text(feedback)


# ------------------------------------------------------------- brain + tree
class FakeTree:
    """A form the fake sink mutates; query_ui filters it like a client."""

    def __init__(self):
        self.elements = [
            el("field", "Name", [100, 100, 200, 30], value=""),
            el("combobox", "Country", [100, 150, 200, 30], value=""),
            el("checkbox", "Newsletter", [100, 200, 20, 20]),
            el("checkbox", "Terms", [100, 230, 20, 20]),
            el("radio", "Pro", [100, 260, 20, 20]),
            el("button", "Delete account", [100, 300, 160, 30]),
        ]
        self.popup_open = False
        self.focused = None
        self.select_all = False
        self.queries = []

    def visible(self):
        out = list(self.elements)
        if self.popup_open:
            out += [
                el("menuitem", "France", [100, 180, 200, 25]),
                el("menuitem", "Israel", [100, 205, 200, 25]),
            ]
        return out

    async def query_ui(self, filt):
        self.queries.append(filt)
        out = self.visible()
        if filt.get("roles"):
            out = [e for e in out if e["role"] in filt["roles"]]
        if filt.get("only_interactive", True):
            out = [e for e in out if e["role"] not in ("text", "heading")]
        text = filt.get("text_contains")
        if text:
            out = [e for e in out if text.casefold() in (e.get("name", "") + " " + e.get("value", "")).casefold()]
        return {
            "app_name": "FixtureApp",
            "elements": copy.deepcopy(out[: filt.get("max_results", 40)]),
            "elapsed_ms": 2.0,
            "truncated": False,
            "fallback_recommended": False,
            "frame": [1280, 800],
        }

    def find(self, role, name):
        return next(e for e in self.elements if e["role"] == role and e["name"] == name)


class FakeSink:
    def __init__(self, tree, clock, killswitch):
        self.tree, self.clock, self.killswitch = tree, clock, killswitch
        self.held = HeldState()
        self.backend = None
        self.commands = []

    def release_all(self):
        return []

    async def execute(self, cmd, frame):
        self.commands.append(cmd.raw)
        tree = self.tree
        if cmd.verb == "click":
            x, y = cmd.args["x"], cmd.args["y"]
            hit = None
            for e in tree.visible():
                bx, by, bw, bh = e["bounds"]
                if bx <= x < bx + bw and by <= y < by + bh:
                    hit = e  # last (topmost) wins: popup options overlay the form
            if hit is not None:
                real = next((e for e in tree.elements if e["name"] == hit["name"] and e["role"] == hit["role"]), hit)
                tree.focused = real
                tree.select_all = False
                if hit["role"] == "combobox":
                    tree.popup_open = not tree.popup_open
                    real["states"] = ["enabled", "expanded"] if tree.popup_open else ["enabled"]
                elif hit["role"] == "menuitem":
                    combo = tree.find("combobox", "Country")
                    combo["value"] = hit["name"]
                    combo["states"] = ["enabled"]
                    tree.popup_open = False
                elif hit["role"] == "checkbox":
                    real["states"] = ["enabled"] if "checked" in real["states"] else ["enabled", "checked"]
                elif hit["role"] == "radio":
                    real["states"] = ["enabled", "selected"]
        elif cmd.verb == "press":
            keys = set(cmd.args["keys"])
            if "a" in keys and keys & {"cmd", "control"}:
                tree.select_all = True
            elif "delete" in keys and tree.focused is not None and tree.select_all:
                tree.focused["value"] = ""
            elif "delete" in keys and tree.focused is not None and not tree.select_all:
                # Brain key naming: "delete" is backspace (macOS naming).
                tree.focused["value"] = tree.focused.get("value", "")[:-1]
            elif "backspace" in keys and tree.focused is not None:
                tree.focused["value"] = tree.focused.get("value", "")[:-1]
            elif "escape" in keys:
                tree.popup_open = False
                tree.find("combobox", "Country")["states"] = ["enabled"]
        elif cmd.verb == "type" and tree.focused is not None:
            if tree.select_all:
                tree.focused["value"] = cmd.args["text"]
                tree.select_all = False
            else:
                tree.focused["value"] = tree.focused.get("value", "") + cmd.args["text"]
        return ExecResult(cmd, posted_t=self.clock.now())


def make_brain(script, tree, monkeypatch):
    monkeypatch.setattr(loop_mod, "RECIPE_SETTLE_S", 0.01)
    clock = SessionClock()
    ring = FrameRing()
    ring.push(Frame(b"\xff\xd8jpeg", 1280, 800, clock.now(), display=DISPLAY))
    ks = KillSwitch()
    provider = FakeProvider(script=script, chunk=37)  # odd chunk: blocks split mid-line
    decider = FakeDecider({"risk": 0, "step_done": 0.9})
    brain = Brain(
        provider=provider,
        decider=decider,
        ring=ring,
        executor=FakeSink(tree, clock, ks),
        gate=SafetyGate(decider),
        clock=clock,
        killswitch=ks,
        config=BrainConfig(max_turns=4, verify_done=False, dry_run=False, platform="windows"),
        printer=lambda msg: None,
        query_ui=tree.query_ui,
    )
    return brain, provider


def test_brain_runs_form_recipe_screenshot_free(monkeypatch):
    tree = FakeTree()
    brain, provider = make_brain([FORM_RECIPE, 'done "filled"\n'], tree, monkeypatch)
    out = asyncio.run(brain.run("fill the form"))
    assert out.status == "done"
    assert [c["images"] for c in provider.calls] == [0, 0]  # query turns only
    assert tree.find("field", "Name")["value"] == "Dana Levi"
    assert tree.find("combobox", "Country")["value"] == "Israel"
    assert tree.popup_open is False
    assert "checked" in tree.find("checkbox", "Newsletter")["states"]
    assert "checked" not in tree.find("checkbox", "Terms")["states"]
    assert "selected" in tree.find("radio", "Pro")["states"]
    ctx = provider.calls[1]["messages"][1].content
    assert "recipe result: all 9 steps ok" in ctx
    assert 'value: field "Name" "" -> "Dana Levi"' in ctx
    assert 'closed: combobox "Country"' in ctx
    assert 'checked: checkbox "Newsletter"' in ctx
    assert "report: done" in ctx


def test_brain_assert_failure_stops_recipe_with_diff_and_state(monkeypatch):
    tree = FakeTree()
    script = [
        'recipe\nawait set(field("Name"), "Dana Levi");\n'
        'await assert(value(field("Name"), "Someone Else"));\n'
        'await check(checkbox("Newsletter"));\nend\n',
        'done "saw the failure"\n',
    ]
    brain, provider = make_brain(script, tree, monkeypatch)
    out = asyncio.run(brain.run("fill the form"))
    assert out.status == "done"  # the planner replans; the run does not die
    assert [c["images"] for c in provider.calls] == [0, 0]
    assert "checked" not in tree.find("checkbox", "Newsletter")["states"]  # step 3 never ran
    ctx = provider.calls[1]["messages"][1].content
    assert "recipe result: FAILED at step 2/3" in ctx
    assert "Steps 3-3 did not run" in ctx
    assert 'value: field "Name" "" -> "Dana Levi"' in ctx  # diff of what did happen
    assert "state now:" in ctx and 'field "Name" = "Dana Levi"' in ctx


def test_brain_recipe_mutation_still_asks_the_safety_gate(monkeypatch):
    tree = FakeTree()
    script = ['recipe\nawait press(button("Delete account"));\nawait check(checkbox("Newsletter"));\nend\n']
    brain, _provider = make_brain(script, tree, monkeypatch)
    asked = []

    async def confirm(cmd, verdict):
        asked.append(cmd.raw)
        return False

    brain.gate.live = True
    brain.gate.confirm = confirm
    out = asyncio.run(brain.run("delete it"))
    assert asked and asked[0].startswith("click ")  # the click was gated by name
    assert out.status == "stopped"  # a denied mutation stops, recipe included
    assert "checked" not in tree.find("checkbox", "Newsletter")["states"]


def test_brain_rejects_program_and_unclosed_recipe(monkeypatch):
    tree = FakeTree()
    script = [
        'recipe\nlet x = field("Name");\nend\n',
        'recipe\nawait check(checkbox("Newsletter"));\n',  # no end
        'done "ok"\n',
    ]
    brain, provider = make_brain(script, tree, monkeypatch)
    out = asyncio.run(brain.run("fill the form"))
    assert out.status == "done"
    assert "checked" not in tree.find("checkbox", "Newsletter")["states"]
    assert "no variables" in provider.calls[1]["messages"][1].content
    assert "not closed with end" in provider.calls[2]["messages"][1].content


def test_brain_set_replaces_prefilled_value_exactly(monkeypatch):
    tree = FakeTree()
    tree.find("field", "Name")["value"] = "old@example.com"
    script = [
        'recipe\nawait set(field("Name"), "dana@example.com");\nend\n',
        'done "replaced"\n',
    ]
    brain, provider = make_brain(script, tree, monkeypatch)
    out = asyncio.run(brain.run("replace the email"))
    assert out.status == "done"
    assert tree.find("field", "Name")["value"] == "dana@example.com"
    assert "value verified exact" in provider.calls[1]["messages"][1].content
