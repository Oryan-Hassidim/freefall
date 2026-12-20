"""Filtered accessibility queries (`query_ui`): filter validation, result
cleaning, the session bridge, command lines, and the planner's text-only
turn (no screenshot, no full table) with screenshot fallback."""

import asyncio

import pytest

from freefall.act.executor import Executor
from freefall.act.quartz import DryRunBackend
from freefall.brain import Brain, BrainConfig
from freefall.capture.ring import FrameRing
from freefall.clock import SessionClock
from freefall.commands import Command, Rejected, parse_line
from freefall.decide.fake import FakeDecider
from freefall.brain.prompt import QUERY_PROMPT
from freefall.elements import normalize_query_filter, parse_query_result, query_header, query_lines
from freefall.providers.fake import FakeProvider
from freefall.safety.gate import SafetyGate
from freefall.safety.killswitch import KillSwitch
from freefall.server.session import Session
from freefall.types import DisplayGeometry, Frame

DISPLAY = DisplayGeometry(1, 0, 0, 1512, 982, 2.0)
MATCH = {
    "id": 1,
    "role": "button",
    "name": "Search",
    "bounds": [700, 130, 68, 28],
    "states": ["enabled", "visible"],
    "supported_actions": ["press", "focus"],
}


def result(elements=None, **kw):
    return {
        "app_name": "FixtureApp",
        "elements": [dict(MATCH)] if elements is None else elements,
        "elapsed_ms": 5.0,
        "truncated": False,
        "fallback_recommended": False,
        "frame": [1280, 800],
        **kw,
    }


# ------------------------------------------------------------------ filter
def test_filter_defaults_and_aliases():
    filt = normalize_query_filter({"roles": ["text_field", "menu_item", "button"]})
    assert filt["roles"] == ["field", "menuitem", "button"]
    assert filt["only_visible"] is True and filt["only_interactive"] is True
    assert filt["max_depth"] == 24 and filt["max_results"] == 40 and filt["timeout_ms"] == 700


@pytest.mark.parametrize(
    "raw",
    [
        {"roles": ["widget"]},
        {"roles": []},
        {"max_results": 0},
        {"max_results": 151},
        {"max_depth": 99},
        {"timeout_ms": 10},
        {"only_visible": "yes"},
        {"text_contains": ""},
        {"app_name": ""},
        {"bogus": 1},
    ],
)
def test_filter_rejects_bad_values(raw):
    with pytest.raises(ValueError):
        normalize_query_filter(raw)


# ------------------------------------------------------------------ result
def test_parse_result_cleans_and_drops_off_frame():
    filt = normalize_query_filter({"roles": ["button"]})
    data = {
        "app": "FixtureApp",
        "frame": [1280, 800],
        "matches": [
            MATCH,
            {**MATCH, "id": 2, "role": "field"},  # not a requested role
            {**MATCH, "id": 3, "bounds": [5000, 130, 68, 28]},  # centre off frame
            {**MATCH, "id": 4, "name": "x" * 500, "value": "y" * 500, "states": ["enabled", "bogus"]},
        ],
        "elapsed_ms": 12.5,
        "truncated": False,
        "fallback_recommended": False,
    }
    out = parse_query_result(data, filt)
    assert [e["id"] for e in out["elements"]] == [1, 4]
    assert len(out["elements"][1]["name"]) == 200 and len(out["elements"][1]["value"]) == 200
    assert out["elements"][1]["states"] == ["enabled"]
    assert out["app_name"] == "FixtureApp" and out["elapsed_ms"] == 12.5
    assert query_lines(out) == ['#1 button "Search" @734,144', f'#4 button "{"x" * 60}" = "{"y" * 60}" @734,144']


def test_parse_result_error_forces_fallback():
    out = parse_query_result(
        {"app": None, "matches": [], "error": "app_mismatch", "fallback_recommended": False},
        normalize_query_filter({}),
    )
    assert out["error"] == "app_mismatch" and out["fallback_recommended"] is True
    assert out["app_name"] is None


# ------------------------------------------------------------------ commands
def test_query_ui_and_screenshot_lines():
    cmd = parse_line('query_ui roles=button,field text="search now" max=10')
    assert isinstance(cmd, Command) and cmd.verb == "query_ui"
    assert cmd.args["filter"] == {"roles": ["button", "field"], "text_contains": "search now", "max_results": 10}
    cmd = parse_line("query_ui all")
    assert cmd.args["filter"] == {"only_interactive": False}
    assert parse_line('screenshot "layout is unclear"').verb == "screenshot"
    assert isinstance(parse_line("screenshot"), Rejected)
    assert isinstance(parse_line("screenshot now"), Rejected)
    assert isinstance(parse_line("query_ui bogus=1"), Rejected)


# ------------------------------------------------------------------ session
def make_session(reply, *, target="FixtureApp", caps=("ax.query", "ax.query.filtered")):
    s = object.__new__(Session)
    s.target_app = target
    s.local = False
    s.capabilities = set(caps)
    sent = {}

    async def request(key, kind, timeout, **data):
        sent.update(kind=kind, timeout=timeout, data=data)
        return reply

    s.request = request
    return s, sent


def test_session_query_ui_sends_filter_and_cleans_reply():
    reply = {
        "query_id": "ax_x",
        "app": "FixtureApp",
        "elements": [],
        "matches": [MATCH],
        "frame": [1280, 800],
        "elapsed_ms": 3.0,
        "truncated": False,
        "fallback_recommended": False,
    }
    s, sent = make_session(reply)
    out = asyncio.run(s.query_ui({"roles": ["button"], "text_contains": "search"}))
    assert sent["kind"] == "ax.query"
    assert sent["data"]["roles"] == ["button"] and sent["data"]["text_contains"] == "search"
    assert "app_name" not in sent["data"]  # absent, never null
    assert out["elements"][0]["name"] == "Search" and out["app_name"] == "FixtureApp"


def test_session_query_ui_unsupported_without_capability_or_target():
    s, sent = make_session(None, caps=("ax.query",))
    out = asyncio.run(s.query_ui({}))
    assert out["error"] == "unsupported" and out["fallback_recommended"] is True and not sent
    s, sent = make_session(None, target=None)
    out = asyncio.run(s.query_ui({}))
    assert out["error"] == "no_target_app" and not sent


def test_session_query_ui_unfiltered_answer_is_discarded():
    # An old client ignores the filter fields and answers with elements.
    s, _ = make_session({"query_id": "ax_x", "app": "FixtureApp", "elements": [{"role": "button"}]})
    out = asyncio.run(s.query_ui({}))
    assert out["error"] == "unsupported" and out["elements"] == []


def test_session_query_ui_timeout():
    s, _ = make_session(None)
    out = asyncio.run(s.query_ui({"timeout_ms": 100}))
    assert out["error"] == "ax_timeout" and out["fallback_recommended"] is True


# ------------------------------------------------------------------ planner
def make_brain(script, query_ui):
    clock = SessionClock()
    ring = FrameRing()
    ring.push(Frame(b"\xff\xd8jpeg", 1280, 800, clock.now(), display=DISPLAY))
    ks = KillSwitch()
    provider = FakeProvider(script=script, chunk=50)
    decider = FakeDecider({"risk": 0, "step_done": 0.9})
    brain = Brain(
        provider=provider,
        decider=decider,
        ring=ring,
        executor=Executor(DryRunBackend(), clock, ks),
        gate=SafetyGate(decider),
        clock=clock,
        killswitch=ks,
        config=BrainConfig(max_turns=4, verify_done=False),
        printer=lambda msg: None,
        query_ui=query_ui,
    )
    return brain, provider


def test_planner_turn_is_text_only_when_query_succeeds():
    seen_filters = []

    async def query_ui(filt):
        seen_filters.append(filt)
        return result()

    brain, provider = make_brain(['click 734 144\ndone "ok"\n'], query_ui)
    out = asyncio.run(brain.run("click search"))
    assert out.status == "done"
    assert provider.calls[0]["images"] == 0  # no screenshot sent
    ctx = provider.calls[0]["messages"][1].content
    assert "Accessibility query result (no screenshot this turn)" in ctx
    assert '#1 button "Search" @734,144' in ctx
    assert "NO screenshot" in provider.calls[0]["messages"][0].content
    assert seen_filters == [{}]


def test_planner_falls_back_to_screenshot_when_query_recommends_it():
    async def query_ui(filt):
        return result(elements=[], fallback_recommended=True, error="ax_unavailable")

    brain, provider = make_brain(['done "ok"\n'], query_ui)
    out = asyncio.run(brain.run("look at the canvas"))
    assert out.status == "done"
    assert provider.calls[0]["images"] == 1
    ctx = provider.calls[0]["messages"][1].content
    assert ctx.startswith("Task:") and "Screenshot:" in ctx
    assert "Accessibility query unavailable (ax_unavailable)" in ctx


def test_planner_query_ui_line_narrows_next_turn_and_screenshot_line_forces_vision():
    seen_filters = []

    async def query_ui(filt):
        seen_filters.append(filt)
        return result()

    script = ['query_ui roles=field text="search"\n', 'screenshot "need to see layout"\n', 'done "ok"\n']
    brain, provider = make_brain(script, query_ui)
    out = asyncio.run(brain.run("find the search field"))
    assert out.status == "done"
    assert [c["images"] for c in provider.calls] == [0, 0, 1]
    assert seen_filters[1] == {"roles": ["field"], "text_contains": "search"}


def test_confirmation_screenshot_allowed_with_trust_guidance():
    # Narrow-window Einstein: correct answer from the tree, then a
    # screenshot "to verify" overwrote it with wrong headings. The fix
    # is guidance, never denial: the screenshot is granted at once,
    # with feedback that tree findings outrank image reading.
    async def query_ui(filt):
        return result()

    script = [
        'screenshot "verify the birth year"\n',
        'done "ok"\n',
    ]
    brain, provider = make_brain(script, query_ui)
    out = asyncio.run(brain.run("report the birth year"))
    assert out.status == "done"
    assert [c["images"] for c in provider.calls] == [0, 1]
    ctx = provider.calls[1]["messages"][1].content
    assert "Trust the query findings above" in ctx
    assert "never" in ctx and "overwrite a tree answer" in ctx

def test_text_only_click_into_field_names_focus_for_typing():
    # The gate's hit test uses the query matches on a text-only turn: a
    # click into a field names the focus, so spaced typing after it does
    # not ask as unknown-focus (the private-background demo regression).
    field = dict(MATCH, role="field", name="Message", bounds=[540, 340, 200, 40])

    async def query_ui(filt):
        return result(elements=[field])

    brain, provider = make_brain(['click 640 360\ntype "hello from Freefall"\ndone "ok"\n'], query_ui)
    out = asyncio.run(brain.run("type a message"))
    assert out.status == "done"
    assert provider.calls[0]["images"] == 0


def test_parse_result_keeps_safety_context():
    match = dict(
        MATCH,
        name="OK",
        label="Confirm",
        placeholder="",
        help="Move to Trash",
        ancestor="Actions",
        dialog="Delete report? " + "x" * 500,
    )
    out = parse_query_result(
        {"app": "FixtureApp", "frame": [1280, 800], "matches": [match]},
        normalize_query_filter({}),
    )
    el = out["elements"][0]
    assert el["label"] == "Confirm" and el["help"] == "Move to Trash"
    assert el["ancestor"] == "Actions" and len(el["dialog"]) == 200
    assert "placeholder" not in el
    line = query_lines(out)[0]
    assert line.startswith('#1 button "OK" in dialog "Delete report?')
    assert len(line.split('in dialog "')[1].split('"')[0]) == 60


def test_query_ui_line_validation_and_prose():
    assert parse_line("query_ui text='search now'").args["filter"] == {"text_contains": "search now"}
    for line in (
        "query_ui max=0",
        "query_ui max=151",
        "query_ui roles=bogus",
        "query_ui roles=",
        'query_ui text=""',
    ):
        assert isinstance(parse_line(line), Rejected), line
    assert parse_line("Screenshot shows the login dialog") is None


def test_text_only_note_follows_coordinate_space():
    from freefall.brain.prompt import system_prompt

    grid = system_prompt("norm1000", query_ui=True, text_only=True)
    assert "0-1000 grid" in grid and "Coordinates are frame pixels" not in grid
    pixels = system_prompt("pixels", query_ui=True, text_only=True)
    assert "Coordinates are frame pixels" in pixels


def test_text_only_click_ok_in_delete_dialog_asks():
    # Regression (agy Windows verification): query matches dropped the
    # dialog context, so clicking OK in a destructive modal reached the
    # gate as a bare button and bypassed the dialog floor.
    ok = dict(MATCH, name="OK", dialog="Delete report? This cannot be undone.")

    async def query_ui(filt):
        return result(elements=[ok])

    brain, provider = make_brain(['click 734 144\ndone "deleted"\n'], query_ui)
    asked = []

    async def confirm(cmd, verdict):
        asked.append((cmd.raw, verdict.reason))
        return False

    brain.gate.live = True
    brain.gate.confirm = confirm
    out = asyncio.run(brain.run("delete the report"))
    assert out.status == "stopped"  # the denied click stops the run
    assert provider.calls[0]["images"] == 0
    ctx = provider.calls[0]["messages"][1].content
    assert '#1 button "OK" in dialog "Delete report? This cannot be undone." @734,144' in ctx
    assert asked == [("click 734 144", 'target is button "OK" in dialog "Delete report? This cannot be undone."')]


def test_text_only_cancel_in_delete_dialog_runs_unasked():
    cancel = dict(MATCH, name="Cancel", dialog="Delete report? This cannot be undone.")

    async def query_ui(filt):
        return result(elements=[cancel])

    brain, provider = make_brain(['click 734 144\ndone "kept"\n'], query_ui)
    asked = []

    async def confirm(cmd, verdict):
        asked.append(cmd.raw)
        return False

    brain.gate.live = True
    brain.gate.confirm = confirm
    out = asyncio.run(brain.run("keep the report"))
    assert out.status == "done" and asked == []


def test_query_names_and_text_are_not_logged():
    async def query_ui(filt):
        return result()

    brain, provider = make_brain(['query_ui text="secret search"\n', 'done "ok"\n'], query_ui)
    events = []
    brain._log = lambda kind, **kw: events.append((kind, kw))
    out = asyncio.run(brain.run("search"))
    assert out.status == "done"
    contexts = [kw["context"] for kind, kw in events if kind == "turn"]
    assert contexts and all("Search" not in c or "names not logged" in c for c in contexts[:1])
    assert all("secret search" not in c for c in contexts)
    assert any("<redacted>" in c for c in contexts[1:])


def test_filter_role_aliases_from_planner_vocabulary():
    # Edge verification: the planner wrote searchbox/textbox and burned a
    # whole turn on the rejection. HTML/ARIA spellings canonicalize.
    filt = normalize_query_filter({"roles": ["searchbox", "textbox", "input", "search_field", "field"]})
    assert filt["roles"] == ["searchfield", "field"]
    assert parse_line("query_ui roles=searchbox,textbox").args["filter"] == {"roles": ["searchfield", "field"]}
    # Word verification: flash-lite wrote togglebutton for the Bold toggle.
    assert parse_line("query_ui roles=button,togglebutton,toggle_button").args["filter"] == {"roles": ["button"]}
    assert normalize_query_filter({"roles": ["togglebutton"]})["roles"] == ["button"]


def test_multiple_query_ui_lines_queue_and_merge():
    # Word verification: the planner emitted two query_ui lines in one
    # reply (tabs + Bold); the second silently overwrote the first.
    seen = []

    async def query_ui(filt):
        seen.append(filt)
        if filt.get("roles") == ["tab"]:
            return result(elements=[dict(MATCH, role="tab", name="Home")])
        if filt.get("text_contains"):
            return result(elements=[dict(MATCH, name="Bold")])
        return result()

    script = ['query_ui roles=tab\nquery_ui text="Bold"\n', 'done "ok"\n']
    brain, provider = make_brain(script, query_ui)
    out = asyncio.run(brain.run("find tabs and Bold"))
    assert out.status == "done"
    assert seen[1:] == [{"roles": ["tab"]}, {"text_contains": "Bold"}]
    assert provider.calls[1]["images"] == 0
    ctx = provider.calls[1]["messages"][1].content
    assert "-- query roles=tab: 1 match, in 5 ms --" in ctx and '#1 tab "Home"' in ctx
    assert "-- query text='Bold': 1 match, in 5 ms --" in ctx and '#2 button "Bold"' in ctx


def test_query_header_reports_cost():
    # Planner transparency: match count, elapsed and truncation head every
    # result, so the model can judge whether querying is paying off.
    assert query_header(result()) == "-- query: 1 match, in 5 ms --"
    big = result(elements=[dict(MATCH)] * 40, elapsed_ms=812.4, truncated=True)
    assert query_header(big, "query outline") == "-- query outline: 40 matches, in 812 ms, truncated --"
    cold = result(elements=[], elapsed_ms=2500.0)
    assert query_header(cold) == "-- query: 0 matches, in 2.5 s --"


def test_query_prompt_explains_costs_and_tradeoff():
    # The model is told how query_ui works, when it wins, what it costs,
    # and that the choice is its own.
    for phrase in (
        "walks the app's accessibility tree natively",
        "no image tokens",
        "best for native apps, forms, controls, headings and text",
        "including below the fold",
        "can take ~1s or more while the tree is built (cold)",
        "repeated queries in the same turn reuse the cached tree",
        "match count, elapsed time and whether it was truncated",
        "Tree findings are authoritative",
        "Query by intent, not one role",
        "act on the role returned",
        "searchfield (click and type)",
        "never overwrite a correct tree answer with something read off an image",
        "better for canvas, images, games, custom-drawn UI, layout, colour or visual state",
    ):
        assert phrase in QUERY_PROMPT


def test_rejected_query_text_is_not_logged_in_feedback():
    # Edge verification: rejected-line feedback embedded the raw query
    # text in the next turn's logged context.
    secret = "\u05e1\u05d5\u05d3"  # Hebrew query text, as in the report

    async def query_ui(filt):
        return result()

    script = [f'query_ui roles=bogus text="{secret}"\n', 'done "ok"\n']
    brain, provider = make_brain(script, query_ui)
    events = []
    brain._log = lambda kind, **kw: events.append((kind, kw))
    out = asyncio.run(brain.run("find it"))
    assert out.status == "done"
    logged = [str(kw) for _kind, kw in events]
    assert logged and all(secret not in entry for entry in logged)
    contexts = [kw["context"] for kind, kw in events if kind == "turn" and "context" in kw]
    assert any("text=<redacted>" in c for c in contexts)


def test_rejected_line_feedback_on_text_only_turn_names_query_not_screenshot():
    # Benchmark A3: on a text-only turn the planner wrote `type #14 ...`,
    # the line was rejected (no element table), and the skipped-lines
    # feedback still told it to "look at the new screenshot" -- there is
    # none on a query turn, so the feedback must name the fresh query
    # results it will actually get.
    async def query_ui(filt):
        return result()

    script = ['type #14 "Dana Levi"\npress return\n', 'done "ok"\n']
    brain, provider = make_brain(script, query_ui)
    out = asyncio.run(brain.run("fill the form"))
    assert out.status == "done"
    assert [c["images"] for c in provider.calls] == [0, 0]
    ctx = provider.calls[1]["messages"][1].content
    assert "after the rejected line did not run" in ctx
    assert "fresh query results" in ctx
    assert "new screenshot" not in ctx



def test_text_search_includes_non_interactive_by_default():
    # Reading page content: `query_ui text="Born"` must find the infobox
    # cell without the planner remembering `all`; explicit wins.
    assert normalize_query_filter({"text_contains": "Born"})["only_interactive"] is False
    assert normalize_query_filter({"text_contains": "Born", "only_interactive": True})["only_interactive"] is True
    assert normalize_query_filter({})["only_interactive"] is True


def test_text_contains_any_normalizes_and_reads_text():
    filt = normalize_query_filter({"text_contains_any": ["Born", "Legacy"]})
    assert filt["text_contains_any"] == ["Born", "Legacy"]
    assert filt["only_interactive"] is False


def test_outline_and_within_normalize():
    filt = normalize_query_filter({"outline": True, "within": "Infobox"})
    assert filt["outline"] is True and filt["within"] == "Infobox"
    assert filt["only_visible"] is False


def test_outline_keeps_below_fold_headings():
    filt = normalize_query_filter({"outline": True})
    data = {
        "app": "msedge",
        "frame": [1280, 800],
        "matches": [
            {"id": 1, "role": "window", "name": "Article", "bounds": [0, 0, 1280, 800], "states": ["enabled", "visible"]},
            {"id": 2, "role": "heading", "name": "Below Fold", "bounds": [20, 3000, 300, 40], "states": ["enabled", "visible"]},
        ],
        "elapsed_ms": 120.0,
        "truncated": False,
        "fallback_recommended": False,
    }
    res = parse_query_result(data, filt)
    assert [e["name"] for e in res["elements"]] == ["Article", "Below Fold"]
    assert res["truncated"] is False


def test_prompt_says_finish_from_tree_without_screenshot():
    assert "Tree findings are authoritative" in QUERY_PROMPT
    assert "Do not stack redundant queries" in QUERY_PROMPT


def test_text_only_prompt_no_fresh_screenshot_promise():
    from freefall.brain.prompt import build_context, system_prompt
    from freefall.types import Frame

    p = system_prompt(query_ui=True, text_only=True)
    assert "fresh screenshot showing the result" not in p
    assert 'screenshot "what is missing"' in p
    ctx = build_context(
        task="t", frame=Frame(jpeg=b"", width=800, height=600, t=0.0), turn=2,
        max_turns=6, held="none", confirmed=[], feedback=[],
        observation="query",
    )
    lines = ctx.splitlines()
    assert "emit say with the answer, then done" in lines[-2]
    assert lines[-1].startswith("Turn 2 of 6")


def test_heading_roles_default_non_interactive_and_below_fold():
    from freefall.elements import normalize_query_filter
    f = normalize_query_filter({"roles": ["heading"]})
    assert f["only_interactive"] is False
    assert f["only_visible"] is False

def test_screenshot_long_reason_truncated_not_rejected():
    from freefall.commands import parse_line
    reason = "x" * 200
    cmd = parse_line(f'screenshot "{reason}"', width=1920, height=1080)
    assert cmd is not None and len(cmd.args["reason"]) == 120


def test_findings_digest_truncates_long_values():
    from freefall.brain.loop import _findings_digest

    long_name = "x" * 100
    groups = [({"text_contains": "x"}, {"elements": [{"role": "text", "name": long_name}]})]
    digest = _findings_digest(groups, set())
    assert any("..." in line and long_name not in line for line in digest)
