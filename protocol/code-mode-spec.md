# Code mode v1 (`recipe` blocks) — design spec

Status: proposed, implemented locally on top of `query_ui`
(`accessibility-query-spec.md`). Brain-only: no wire change, no new
capability, no new dependency. Clients see the same gated click/type/press
lines and the same `ax.query` filters as before.

**Placement recommendation: a separate PR, after `query_ui` lands.** Code
mode is a planner-surface change with its own review questions (grammar
scope, prompt cost, failure semantics); folding it into the `query_ui` PR
would make both harder to review and would couple a proven observation
mechanism to an unproven acting one. It should also land only after the
form acceptance run below passes live on at least one platform, with the
numbers reported the same honest way as the `query_ui` benchmark.

## Problem

`query_ui` made observation cheap, but acting is still one command line per
planner turn: click the field, wait a turn, type, wait a turn, click the
combobox, wait a turn, click the option, hope the popup closed. A known
form costs 6–10 model turns, and the failure that motivated this design —
a combobox popup left open swallowing the next clicks while the planner
reported success — is invisible until the next observation, by which time
the plan has already moved on.

Code mode lets the planner emit the whole known sequence as one block,
executed step by step against fresh accessibility queries, with each step
verified by a before/after diff and explicit asserts. The planner gets one
result report (per-step diff, captures, current state) on the next turn,
with no screenshot.

## The language decision

Three shapes were considered:

1. **Real TypeScript/JavaScript in an embedded engine (QuickJS).** The
   surface models write best, with real variables, loops and conditionals.
   But it is a new dependency in a project that pins its dependency set
   deliberately, plus a sandboxing and resource-limit design (a recipe
   must not be able to spin, allocate, or reach anything but the verb
   table). That is a maintainer decision, not a drive-by.
2. **A flat line DSL** (`set field "Name" "Dana"`). Smallest grammar, but
   a new syntax the planner must learn from the prompt alone, and every
   future verb/selector/assertion grows the same ad-hoc line grammar that
   `commands.py` already carries.
3. **A TypeScript-shaped surface over a closed grammar (chosen for v1).**
   Call expressions, string literals, `await`, semicolons and `//`
   comments — the shape the planner already emits reliably — parsed by one
   small recursive-descent parser into a closed AST: a flat list of verb
   steps over role+name selectors. No variables, loops, conditionals,
   imports, operators or property access; anything outside the grammar is
   rejected before step one with a message naming what is allowed.

The honest risk of (3) is the one raised against it: a TS *subset*
interpreter is the worst maintenance outcome if it grows by accretion —
each "just add variables / just add if" makes it a worse language than
either neighbour. The guardrail is explicit: **v1's grammar is closed, and
the upgrade path is (1), not grammar growth.** If recipes prove out and
the maintainer accepts an embedded engine, the verb/selector/assertion
surface below becomes the host API of a real JS sandbox and this parser is
deleted. If they do not prove out, deleting one module and one prompt
section removes the feature. What must not happen is this parser slowly
becoming a language.

## Syntax

```text
recipe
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
```

- The block is `recipe` on its own line, steps, `end` on its own line.
  Lines before/after the block in the same reply run in order as normal
  command lines. An unclosed block runs nothing.
- `await` and semicolons are optional; `//` and `/* */` comments and
  single/double/backtick string literals are accepted (no template
  interpolation). At most 32 steps.
- Verbs: `set(selector, "text")`, `select(combobox, "option")`,
  `check` / `uncheck(checkbox)`, `choose(radio)`,
  `press(selector)` or `press("Enter")` / `press("ctrl+a")`,
  `wait(selector)`, `assert(...)`, `capture(selector)`,
  `report("text")`. Verb/role mismatches (`set` on a button, `select` on
  a field) are parse errors, before anything runs.
- Assertions: `value(selector, "text")`, `checked`, `unchecked`,
  `closed`, `open`, `exists`, each over a selector.
- Selectors: `field` / `textbox` / `searchfield` / `combobox` /
  `checkbox` / `radio` / `button` / `link` / `tab` by name,
  `el("role", "name")` for any protocol role, and
  `within("section", selector)` to scope to a named section (the existing
  `query_ui within=` filter).
- `capture` is write-only: the element's name/value/state go into the
  result report for the planner; nothing binds back into the recipe.

## Execution semantics

Implemented in `src/freefall/recipe.py` (pure: parser, matching, asserts,
diff) and `Brain._recipe` in `src/freefall/brain/loop.py` (execution).

- **Fresh resolution per step.** Each selector resolves through the
  existing `query_ui` machinery (role + substring name filter, `within`
  when given), never from the turn's stale element list. Matching ranks
  exact name > prefix > contains over name/label/placeholder/help, with
  label decorations (`Name:`, `Name *`) stripped. A tie at the best rank —
  exact ties included — fails the step with the candidates named; acting
  on a guess between two same-named controls is how the wrong record gets
  edited. Disabled elements do not resolve for acting verbs. One
  roles-only retry covers a planner name longer than the label.
- **Every mutation is a normal gated command.** Clicks land on the
  resolved element's bounds centre; `set` clicks, selects all
  (cmd/ctrl+A per platform) and types; `press("key")` is a press line.
  Each goes through the existing dispatch path — Safety Gate assessment
  (with the freshly queried element folded into the gate's hit-test
  context, so dialog/name floors apply), refocus rules, session command
  ids, executor. A gate denial or executor failure stops the recipe (and,
  as with any denied mutation, the run). Guide mode refuses recipes
  outright, like every acting line.
- **`check`/`uncheck`/`choose` are idempotent**: already in the wanted
  state means no click, noted in the report.
- **Combobox `select`** clicks the combobox open, queries the popup
  options (menuitem/cell/row/text/button/link roles matching the option
  name, exact > prefix > contains, ambiguity fails), clicks the option,
  then verifies the popup closed: re-query, and if still expanded press
  Escape, then Tab, re-checking each time. Still expanded after that
  fails the step. No option found fails with the options seen, after
  pressing Escape so the popup does not swallow whatever comes next.
- **Before/after diff per step.** A snapshot query (explicit interactive
  roles, so field values are read on every client) runs before the recipe
  and after each step; the report carries the diff: value changes,
  checked/unchecked, opened/closed, focus moves, appeared/disappeared.
  Element identity for diffing is role + normalized name + occurrence
  among same-named siblings (bounds move on scroll/popup, so they cannot
  be identity). Diff lines are capped.
- **Failure stops the recipe, not the run.** A failed step or assert
  stops execution there; remaining steps do not run. The next turn is a
  fresh accessibility query (no screenshot unless the planner asks) whose
  feedback carries the failure, every completed step with its diff, and
  the current state list — the planner replans from evidence instead of
  discovering the half-filled form two turns later.
- **Bounds.** 32 steps, a 45 s overall deadline checked between steps and
  queries, `wait` polls at most 5 s. Interrupts and the killswitch stop
  the recipe between steps and between sub-commands.
- **Dry-run** resolves selectors and dispatches simulated lines, but
  asserts report "not checked in dry-run" and a `select` whose popup
  never opens (nothing was really clicked) is assumed, per the dry-run
  contract that confirmed commands worked.
- **Privacy.** Recipe source, set values, selector names and diff values
  are redacted from run logs the same way `query_ui text=` is; the result
  report itself goes to the planner, which wrote the values. The log
  event carries only step counts.

## Prompt

One section appended to `QUERY_PROMPT` (only when `query_ui` is available,
never in Guide mode): the form example above including the
verify-the-popup-closed assert, the verb/selector list, the ambiguity
rule, the 32-step cap, "not JavaScript", and when to prefer a recipe
(known form) versus single lines/screenshot (each step depends on the
last). It is stated once in the system prompt, not repeated per turn; the
per-turn cost is the result report, which replaces the turns it saves.

## Acceptance

Offline (`tests/test_recipe.py`, fake tree, Safety Gate live): the form
recipe above runs screenshot-free end to end (set, select with popup
close verification, check, choose, three asserts, report), the result
report carries the value/closed/checked diffs, an assert failure stops
the recipe with diff + state and the next step unrun, a denied mutation
inside a recipe asks and stops, and programs (`let`, `import`, loops) and
unclosed blocks are rejected with nothing run. Parser, matching
(exact/prefix/contains, ambiguity candidates, disabled), diff
(value/checked/opened/closed/focus/appeared/disappeared) and every
assertion kind are unit-tested.

Live acceptance still owed before this is proposed upstream: the same form
recipe against a real form on macOS and on Windows, all turns
screenshot-free, popup verified closed, plus one deliberate assert
failure to see the replan. Report turns/tokens against the line-by-line
baseline, honestly, including the extra snapshot queries (roughly two
warm queries per step).

## Limitations

- **State reporting is client-dependent.** `checked`/`unchecked`/`open`/
  `closed` asserts, check idempotence and the opened/closed diff read the
  `checked`/`selected`/`expanded`/`focused` states in query matches. The
  macOS client reports real AX states; the Rust clients currently report
  only enabled/disabled/visible (see `accessibility-query-spec.md`
  limitations), so on Windows/Linux a checkbox's checked state and a
  combobox's expanded state are not yet visible to the brain — `check`
  will click (toggling an already-checked box off) and `assert(checked)`
  will fail. Reporting Toggle/SelectionItem/ExpandCollapse pattern states
  in the Rust query walk is the prerequisite for Windows acceptance; it is
  a client change, deliberately not smuggled into this brain-only v1.
- **Acting is bounds-centre click + keyboard**, like `query_ui` acting
  today; there are no actionable element handles yet. A control that
  moves between its resolve query and the click can be misclicked; the
  after-step diff and asserts are the detection, not prevention.
- **No branching on captured values.** `capture` reports to the planner;
  a recipe cannot decide. Anything conditional is two recipes with a
  planner turn between, until/unless the embedded-engine path is taken.
- **Snapshot diffs cap at 40 elements** and skip unnamed elements; on a
  huge page the diff may miss changes outside the snapshot. Targeted
  asserts remain the reliable check.
- **`set` replaces via select-all + type.** Fields that reject
  select-all, mask input, or reformat on the fly may end with a different
  value; `assert(value(...))` is how the planner finds out.
- **Combobox options must appear in the accessibility tree** under a
  known option role with the option's name. Canvas-drawn or
  virtualized-away options fail the step with what was seen; the planner
  falls back to screenshot lines.
