# Accessibility-first UI querying (`query_ui`) — design spec

Status: proposed. This document is the design record for the change; the wire
contract itself lives in `freefall-protocol.v1.json` and `protocol/README.md`.

Placement note: this spec lives in `protocol/`, not `docs/`, because `docs/`
is the public website tree, not developer documentation.

## Problem

Every planner turn currently sends the model a screenshot plus, when the
client is bound to a target app, an accessibility element table of up to 150
rows (`ax.elements`). The screenshot is the expensive part: vision tokens on
every turn, even when the task only needs "find the Search field and type".
The table is also unfiltered: the model pays for every row whether or not it
is relevant.

`query_ui` inverts this. A deterministic, non-LLM filter runs natively in the
client, at the OS accessibility boundary, and only the compact filtered
result reaches the model. The screenshot becomes the fallback, not the
  default. Requesting one requires a reason (`screenshot "what is missing"`)
  naming the visual fact the tree does not show, so reflexive confirmation
  screenshots cost a thought while genuinely visual tasks pass immediately.
default.

Two requirements drive the design:

1. **Accessibility instead of screenshot whenever possible.** When a query
   succeeds, the planner turn contains no image and no full element table —
   only the filtered matches (at most `max_results`, default 40).
2. **The query is dumb and native.** Roles/text/visibility filtering happens
   during the client's accessibility traversal. The raw tree never crosses
   the WebSocket, and Python never receives unfiltered elements to trim.

## Existing machinery this builds on

- `ax.query` / `ax.result`: a brain→client request/response pair correlated
  by `query_id`, capability-gated (`ax.query`), already implemented by the
  macOS, Windows and Linux clients for Live mode. `query_ui` extends this
  pair with optional filter fields instead of adding new event types, which
  keeps the envelope registry, dispatch tables and four protocol mirrors
  unchanged in shape. New optional fields keep protocol v1.
- `ax.elements`: the pushed, capped element table with `#N` ids and client
  revalidation before acting. It remains the screenshot-turn companion and
  the acting surface for element commands.
- Privacy rules (`protocol/README.md`): accessibility reads only the bound
  target; secure text fields and everything under them are never read or
  listed; another app's name never reaches the brain; Private mode fails
  closed; dry-run is the default.

Duplicate check (December 2026): all 1,679 PRs and 290 issues were searched
for accessibility/a11y/UIA/UI Automation/AXUIElement/query_ui/semantic/DOM/
tree. `query_ui` has zero mentions; no open PR or issue proposes a filtered
on-demand accessibility query. Adjacent work is complementary: OCR fallback
(#1961), missing-table surfacing (#1858), bounded Windows UIA walk (#1845),
Private-mode coupling rationale (#1726), MCP observe lacking an element
table (#1510).

## Wire protocol

Capability: clients that implement filtered queries advertise
`ax.query.filtered` in `session.create`. The brain sends filter fields only
to those clients. A filtered request answered without `matches` means an old
client ignored the filters; the brain discards that answer and reports
`unsupported` with `fallback_recommended: true` rather than passing
unfiltered data to a model.

### Request: `ax.query` with filter fields (brain → client)

All fields optional; absence of every filter field is today's unfiltered
query. Presence of any filter field makes it a filtered query.

| Field | Type | Default | Meaning |
|---|---|---|---|
| `query_id` | string | — | Correlation id (existing). |
| `app_name` | string | — | Assertion, never a selector (see Privacy). |
| `roles` | string[] | all | Normalized roles to keep (enum below). |
| `text_contains_any` | string[] | — | Up to 8 substrings matched OR in one native walk; exact matches rank before substring matches before the cap. Planner syntax: `text="a\|b\|c"`. |
| `text_contains` | string | — | Case-insensitive substring over name/label/value. |
| `outline` | bool | `false` | Semantic skeleton: window/document, landmarks, headings, named sections with descendant counts (`depth`, `summary`); unnamed wrappers pruned, children promoted. |
| `within` | string | — | Restrict to the best-matching named section subtree (drill in after an outline). |
| `only_visible` | bool | `true` | Native visible state and centre inside the frame. |
| `only_interactive` | bool | `true` | Has a supported action or is focusable/text-entry. When `text_contains` is set and this is omitted, the brain defaults it to `false`: searching for text searches headings, labels and cells too. |
| `max_depth` | int 1–32 | `24` | Traversal depth cap (window roots are depth 0). |
| `max_results` | int 1–150 | `40` | Match cap; hitting it sets `truncated`. |
| `timeout_ms` | int 50–5000 | `700` | Client walk deadline. |

Normalized roles: `button`, `checkbox`, `radio`, `menuitem`, `menubutton`,
`popupbutton`, `link`, `disclosure`, `tab`, `field`, `textarea`,
`searchfield`, `combobox`, `cell`, `row`, `slider`, `incrementor`,
`colorwell`, `text`, `image`, `window`, `group`, `document`, `terminal`,
`other`. macOS raw AX roles map down to these (`AXButton` → `button`,
`AXTextField` → `field`, …); Windows/Linux already emit normalized roles.
Brain-facing tools accept the aliases `text_field`/`textbox`/`text_box`/
`input` → `field`, `searchbox`/`search_field` → `searchfield`,
`menu_item` → `menuitem`, `list_item` → `cell`, and
`togglebutton`/`toggle_button` → `button`, canonicalized and
deduplicated before the wire; unknown roles are still rejected.

The depth and timeout defaults come from real Windows verification:
Chromium/Edge nests page controls deeper than 12 levels (a Wikipedia
search box was missed at depth 12 and found in the deeper tree), while
the provider call that materializes the subtree dominates walk cost and
client-side conversion/filtering is negligible, so depth 24 costs little
and `max_results` still caps what reaches the model. The 700 ms deadline
(plus brain wait headroom) absorbs provider spikes and synchronous
capture ticks that previously forced screenshot fallback.

Unfiltered `ax.query` and `ax.elements` keep
sending platform roles exactly as today; normalization applies only to
filtered results.

### Response: `ax.result` with `matches` (client → brain)

Existing fields stay (`query_id`, `app`, `elements`, `windows`, `frame`).
A filtered answer sets `elements: []` and adds:

| Field | Type | Meaning |
|---|---|---|
| `matches` | object[] | Compact filtered elements (below). |
| `elapsed_ms` | number | Client-measured walk time. |
| `truncated` | bool | Cut by `max_results`, `max_depth`, node cap or deadline. |
| `fallback_recommended` | bool | Tree empty/unreliable; use vision. |
| `error` | enum | `app_mismatch`, `no_target_app`, `ax_unavailable`, `ax_timeout`. |

Each match: `id` (ordinal within this result only), `role` (normalized),
`name` (first of title/label/placeholder/help/id, one line, ≤200 chars,
omitted when empty), `value` (≤200 chars, omitted when empty; never read
from secure fields), `bounds` (`[x, y, w, h]` frame pixels, top-left
origin), `states` (exactly one of `enabled`/`disabled`, plus `visible`,
`focused`, `selected`, `checked`, `expanded` when natively true), and
`supported_actions` (subset of `press`, `focus`, `set_value`, `increment`,
`decrement`, `show_menu`; advertisement only — acting still goes through
`computer.commands` and the safety gate).

Matches also carry the safety context the element table carries, so a
text-only click is classified by the gate exactly like a table click:
`dialog` (title and text of the sheet/dialog/alert the element sits in,
≤200 chars — clicking "OK" under "Delete report? This cannot be undone."
asks first), `ancestor` (nearest named ancestor, only when the element
has no name), and the secondary names `label`/`placeholder`/`help` when
they differ from `name`. `text_contains` does not search `dialog` or
`ancestor`: every button in a dialog would match.

`fallback_recommended` is true when the native answer is missing or
unreliable: any `error`, no accessibility permission, a deadline hit with
no matches, or a tree with no elements at all (canvas-only app). It is
false on success, including an empty `matches` from a targeted filter and
mere truncation — the right response then is a narrower query, not pixels.
Standard window chrome (title bar, system menu, Minimize/Maximize/Restore/
Close caption buttons) does not count as client content for this decision:
a canvas-only window whose tree holds only chrome recommends fallback even
though the chrome controls are returned as matches, and an explicit text
query that finds its chrome control (e.g. `text_contains: "close"`) is a
success with `fallback_recommended: false`. (Found in real-Windows
verification, where the four title-bar buttons otherwise defeated the
fallback; caption buttons exposed as direct window children with no
title-bar container are recognized beside their Minimize/Maximize/Restore
siblings, while a lone client-area Close button stays content.)

Brain-synthesized results (no wire round-trip): capability absent →
`error: "unsupported"`; brain-side wait expiry → `error: "ax_timeout"`.
Both carry `fallback_recommended: true`. The brain-facing name for the
result is `query_ui_result`, with `app` renamed to `app_name`.

### Privacy and the `app_name` deviation

The original draft had `app_name` select the app to read. That conflicts
with the protocol rule that accessibility reads only the bound target and
with the deliberate Private-mode coupling in #1726 (the tree is a deeper
surface than a screenshot, offered only for one consented app). So:

- Filtered queries run only in sessions bound to one target app (the same
  condition under which `ax.elements` tables are accepted).
- `app_name` is an optional assertion. If it does not match the bound
  target (case-insensitive), the client reads nothing and answers
  `error: "app_mismatch"`, `app: null`, empty `matches`. The other app's
  name is never leaked.
- Secure fields and their subtrees are excluded before matching, so
  `text_contains` cannot be used as an oracle for a password. Values are
  truncated natively and cleaned again brain-side (untrusted app text).
- The legacy `app` field on `ax.query` keeps its existing meaning; it is
  not reused for the assertion because changing its meaning would need v2.

## Native filtering and performance guardrails

Filtering happens during traversal in the client, never by dumping the tree
to the brain:

- **macOS (`app/`, Swift):** bounded `AXUIElement` walk reusing the existing
  element-table traversal, deadlines and secure-field exclusion; role/text/
  visibility/interactive predicates prune subtrees before children are read.
  Runs off the main thread with the query deadline.
- **Windows/Linux (`clients/`, Rust):** filtering runs in the shared
  client core (`clients/core/src/query.rs`) over the backend's bounded
  materialized tree (UI Automation `BuildCache` on Windows, AT-SPI on
  Linux) and only matches cross the wire. The session passes the query's
  depth cap, deadline and value need into the backend walk
  (`TreeOptions`): on Windows the conversion walk stops descending at the
  deadline (partial tree, reported `truncated`, or `ax_timeout` with no
  matches), reads one level past `max_depth` so the depth cut is reported,
  does not mutate the live element store the act path uses, and skips
  cross-process `ValuePattern` reads the filter cannot use — the default
  untargeted pre-query and role filters excluding value-bearing fields
  return matches without `value`, while text search, explicit field-role
  filters and `only_interactive: false` read values (plain text fields
  only, never password fields). The lazy-tree retry is skipped once the
  deadline is nearly spent. It is still not property-condition pruning
  inside the OS walk: `BuildCache` materializes the whole subtree in one
  synchronous provider call that cannot be interrupted or depth-limited,
  so a slow provider can overrun the deadline before conversion starts.
  Linux currently forwards to its existing bounded AT-SPI walk, so its
  matches keep values on every query.
- **Unsupported platform/client:** no `ax.query.filtered` capability; the
  brain synthesizes `unsupported` and falls back. No partial emulation in
  Python.

Guardrails, all platforms: hard deadline (`timeout_ms`; on expiry return
partial matches with `truncated: true`, or `ax_timeout` if none); skip
offscreen/hidden and zero-size subtrees when `only_visible`; respect
`max_depth` and `max_results`; node-visit cap so heavy Electron/Chrome
trees cannot blow up the walk.

Lazy accessibility: Chromium/Electron apps often build their tree only
after the first accessibility touch (macOS: `AXManualAccessibility`, which
the client already sets for secure-field masking). If the first walk finds
an unexpectedly empty tree, the client retries once after a short delay,
still inside the deadline, before reporting `fallback_recommended`.

## Planner flow (accessibility first)

Today `_turn` always sends frame image(s) plus up to 150 table rows. New
flow, when the session is target-bound and the client advertises
`ax.query.filtered`:

1. Before building the turn, the brain runs a deterministic pre-query
   (default filters: visible + interactive, `max_results` 40), or the
   targeted filter the planner requested last turn with a `query_ui` line.
2. On success with matches and `fallback_recommended: false`, the turn is
   **text-only**: no image, no full table. Context lists the matches as
   compact lines with bounds centres in frame pixels. The frame is still
   held locally for coordinate validation, safety assessment and drawing;
   it is simply not sent to the model.
3. On `fallback_recommended`, error, unsupported, or zero matches, the turn
   is today's screenshot + table turn. The reason is logged.
4. The planner can narrow with a `query_ui` command line
   (`query_ui roles=button,field text="search"`), which runs natively and
   feeds only the new filtered result into the next turn, still text-only.
   Up to 3 `query_ui` lines in one reply queue and run sequentially
   before the next turn; their matches merge into one text-only turn,
   labelled by the filter that produced each group (ids renumber across
   groups), and the turn falls back to a screenshot only when no queued
   query produced usable matches. (On Word the planner asked for ribbon
   tabs and Bold in one reply; a single pending filter silently dropped
   the first.) Role spellings the planner naturally writes — `searchbox`,
   `search_field`, `textbox`, `text_box`, `input`, `togglebutton` —
   canonicalize to `searchfield`/`field`/`button` in both line parsers instead of rejecting the
   line and burning the turn; the prompt lists the protocol roles.
   It can also emit `screenshot` when the task is inherently visual
   (canvas, images, games, custom-drawn UI), forcing a vision turn next.
5. Actions from a text-only turn use coordinates (match bounds centres) or
   keyboard, through the unchanged safety gate, Background/Dry-run modes
   and kill switch. `press #N`-style element commands remain available on
   screenshot turns with a table; query match ids are result ordinals, not
   table ids, and are not directly actionable in this version (see
   Limitations).

Guide mode keeps today's flow in this version.

MCP: a `query_ui` tool exposes the same filtered query to MCP clients
(addressing #1510's missing element table) and returns the compact result
as JSON without any image. It obeys the same target-bound restriction.

Telemetry: each query logs a local JSONL `query_ui` event (turn, elapsed,
match count, truncated, fallback, error, whether a screenshot was sent).
Query text and element names are not logged: the event carries counts
only, the logged turn context replaces the match lines with their count,
and confirmed `query_ui` lines have their `text=` redacted — including
rejected-line feedback embedded in the logged context, which once leaked
the raw query text there. (The rest of
the logged context follows the existing run-log rules, as on screenshot
turns.) Replay tolerates the new event type like other timing events.

## Token-savings expectation (estimate)

Provider image pricing varies, so this is an order-of-magnitude estimate,
not a measurement: a screenshot turn costs the image (often roughly a
thousand vision tokens at typical frame sizes, provider-dependent) plus up
to ~150 element lines. A successful query turn costs at most 40 short
lines and no image. For control-finding tasks that is an estimated
80–95% reduction in per-turn observation tokens; visual tasks still pay
for screenshots on fallback turns. The telemetry event above lets this be
measured per run instead of guessed.

## Compatibility

- Optional fields only; protocol stays v1. Old clients never receive
  filter fields (capability gate). Old brains never send them; new clients
  answer unfiltered queries exactly as before.
- Rust brain mirror (`clients/protocol/src/brain.rs`) must learn the new
  `ax.result` fields because it rejects unknown fields.
- No new dependencies, no remote telemetry, offline tests only.

## Acceptance criteria

- Filtered query returns only matches; raw tree never crosses the wire.
- Successful pre-query ⇒ provider receives no image and no full table
  (tested with a fake provider/client); fallback ⇒ screenshot turn (tested).
- `app_name` mismatch reads nothing and leaks no other app name.
- Secure-field values never appear in matches, prompt, MCP result or logs.
- Timeout, truncation and empty-tree behaviour set the documented flags.
- Existing test suites pass with no new failures versus baseline; protocol
  spec tests cover the new fields in all four mirrors.
- MCP `query_ui` returns the compact result with no image.

## Limitations

- Query match ids are not actionable handles yet; acting uses bounds
  centres or keyboard. Retaining a client-side query snapshot for
  `press #id` with revalidation is a follow-up.
- The pre-query filter is generic (visible + interactive). Tasks needing
  non-interactive text may need a planner `query_ui` line or a screenshot.
- Guide mode and Live mode keep their current observation flow.
- Native macOS/Windows code cannot be compiled in the Linux development
  environment; it is reviewed statically and covered by shared-logic tests
  where the architecture allows, with CI as the compile gate.
- Platform parity is partial: Rust matches report only
  enabled/disabled/visible states and role-derived supported actions (no
  focused/checked/expanded, no pattern-derived actions), Windows help
  text and the Linux description both arrive as `label` (mirrored into
  `help`), and some role mappings are coarse (Windows spinner → `slider`,
  list/tree item → `row`, edit → `field`). Swift reads real AX states and
  actions.
- On Windows the deadline and depth cap bound the client-side conversion
  walk, not the single synchronous `BuildCache` provider call, which still
  materializes the whole subtree; UIA property-condition/`TreeWalker`
  pushdown inside the provider walk is not done. Default untargeted Windows
  matches omit field `value` (see Native filtering); a planner that needs
  current values asks with `text_contains`, a field role, or
  `query_ui all`.
