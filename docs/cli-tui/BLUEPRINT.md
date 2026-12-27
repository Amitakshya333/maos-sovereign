# MAOS Sovereign TUI: blueprint

> Status: approved by the owner on 2026-12-27. Build orders: `orders/00-READ-FIRST.md`. If this file and the orders disagree, the orders win.
> The prototype in `prototype/` is the visual spec. If this file and the prototype disagree about looks, the prototype wins.
>
> Try it: `node docs/cli-tui/prototype/maos-tui.mjs`. Check it: add `--test`. In a browser: serve the folder and open `index.html`.

## 1. The idea

Six rooms, one composer, and a team with faces.

The current TUI is a dashboard: 19 views, a menu rail, cards and an inspector. The GUI is a workplace. This blueprint brings the workplace over:

- **People, not menu items.** The list on the left is your coworkers. Each has the face you know from the GUI.
- **One composer.** It is always in the same place and always says who will answer.
- **One place that speaks.** Results and background work appear in the island in the top bar, nowhere else.
- **Depth from tone.** No boxes inside boxes. Panels differ by a few percent of brightness.

## 2. Where each GUI screen goes

| GUI screen | Terminal | Change |
|---|---|---|
| Coworkers | Team | The rail becomes the people list |
| Chat | Team › new thread | One conversation style |
| Agent Cockpit | Home, System › Overview | What needs you is on Home; machine health is in System |
| Code | Code | Files, diff, terminal and agent in one view |
| Inbox, Approvals Queue | Inbox › Queue | Joined |
| Mail | Inbox › Mail | |
| Contacts | Inbox › Contacts | |
| Routines | Routines › Week, List | Calendar first |
| Company vault | Library › Vault | Graph on `ctrl g` |
| Library, Artifacts Store | Library › Files | Joined |
| Evidence Workbench | Library › Evidence | |
| Memory | Library › Memory | Also shown per coworker on `F2` |
| Knowledge Search | `ctrl k` | Search is available from every room |
| Models & VRAM | System › Models | |
| Network Monitor | System › Overview | |
| Activity | System › Activity | |
| Settings | System › Settings | |
| Dive HUD | `F4`, over any room | |
| New coworker | Team › New coworker | Needs a daemon endpoint, see section 9 |
| Floating notch | The island | The desktop overlay itself stays in the GUI |

## 3. Team chat

**How a team conversation works**

1. You write to Ring, or to anyone directly. `@Analyst` in a message hands that message to Analyst.
2. Ring splits the work. Each `delegation` event with status `started` adds a colleague to the thread: face, name, "joined to find the baseline".
3. When that delegation finishes, its `report` becomes that colleague's own message.
4. Ring closes with the answer. Files are chips. Steps fold into one line, such as `6 steps · 1 file saved · 48s`.

The daemon already sends what this needs: `bot_id`, `task`, `status` and `report` in the `delegation` event. The grouping happens in the client.

**Rules**

- Never show run ids, raw tool names or model reasoning. They stay in System › Activity.
- While work runs, show the plan with one live line. When it finishes, fold it.
- A question sits in the thread, under the coworker who asked. It is also in Inbox › Queue.
- A draft stays with the thread it was typed in.

**Faces**

- Use `GET /api/bots` for names and roles. The prototype uses the GUI's sample names. The real ones are Ring Lead, Analyst, Doc Writer, Specialist and Monitor.
- Pick shape and colour by bot id, with a stable hash for unknown ids.
- Draw them as shapes, not pixels. Each outline cell takes the best-fitting glyph from eighth blocks, quadrants and wedges (U+1FB3C–51, U+E0B8, U+E0BA). `SNAP` in `draw.mjs` holds the tuned curve for each size; copy the table, do not search at runtime.
- Windows Terminal draws the wedges itself from 1.25. Older terminals need the `simple` set (blocks only). Make it a setting: smooth, simple, initials. Default to `simple` when the terminal is unknown.
- Real images are not possible in the owner's pane: Herdr passes only Kitty graphics, and only to terminals that support them.
- Shade from light to slightly darker, top to bottom only, around the coworker's name colour.
- With 256 colours, use one flat colour. With 16 colours, ASCII or `NO_COLOR`, use initials: `[An]`.

**What they do**

| You | They |
|---|---|
| Click one | It hops, reacts and says one line. Four quick clicks make it dizzy |
| Click anywhere on Home | Everyone looks there |
| Type on Home | Everyone looks at the composer |
| Give one work | Its eyes move while it works |
| Leave for 45 s | They doze off. Any key wakes them |

Clicks only. Following the pointer needs hover tracking, which breaks selecting text. Reduced motion turns off hops and size changes.

**Home**

From top to bottom: the team, the composer, what needs you beside what was done while you were away, and today as one line. The coworker you pick steps forward and grows; the rest stay on the same floor. `↓` moves into the list and `enter` opens an item. Home never approves anything.

**While someone works**, a message to them steers the same job. It does not start a new one. The daemon stores such notes today but never reads them; order 01B fixes that first. `@` adds coworkers or files. Click the model name, or type `/model`, to change it.

## 4. Code

Four areas: files, editor or diff, terminal, agent. The agent's column has its own composer.

- `@` adds a file. `/test`, `/fix`, `/explain` and `/run` are commands.
- A change is a real diff in the editor, with one question: Apply or Skip. The daemon asks before it changes the file, so the prototype's Keep and Undo would be wrong.
- Test results appear in the terminal area and as one line in the agent's reply.
- Under 124 columns the file list folds. Under 34 rows the terminal folds. Under 96 columns the prototype shows only the agent; the real build must show the diff before it accepts Apply.
- The engine is unchanged: Code sessions through `code_api.rs`.

## 5. Look

Tokens come from `web-gui/src/styles/tokens.css`, already ported in `theme.rs`.

| Rule | Detail |
|---|---|
| One accent | Teal means selected, primary or live. Amber means "needs you". Nothing else is amber. |
| Coworker colour | Only for that coworker's name, cursor and composer edge. Halve its brightness in the light theme. |
| Three text levels | `text`, `text2`, `muted`. `faint` is for decoration, never for words that matter. |
| Soft edges | Raised surfaces end in half-block rows (`▀ ▄`), so a panel has half a cell of padding. |
| Meters | A thin line (`━`), never a solid block. |
| Copy | Plain sentences. "Nothing needs you.", not "0 pending approvals". |
| Width | Prose stops at 84 columns. |

**Sizes**

| Pane | Layout |
|---|---|
| 130 and wider | List, conversation, details |
| 84 to 129 | List and conversation; details on `F2` |
| 60 to 83 | One pane. Lists open with `enter`, close with `esc` |
| Under 60 × 18 | One sentence asking for more room |

**States every room needs:** empty (say what to do next), loading (keep the last data and show a spinner in the island), reconnecting (keep the page, disable decisions), daemon down (one sentence and the key that starts it), old data (show its age).

## 6. Keys

One rule: **while the message is empty, tab and arrows move you. Once you type, they edit.** Nobody has to leave the composer to navigate.

| Key | Action |
|---|---|
| `tab`, `alt 1`–`6`, `alt 0` | Next room, a room, Home |
| `ctrl k` | Find a room, coworker, file or action. No match: ask Ring |
| `ctrl ↑ ↓` | Switch coworker |
| `ctrl y`, `ctrl n` | Allow or deny the card you can see |
| `/send` | The only way an email leaves |
| `ctrl x`, `esc esc` | Stop the work, stop Dive |
| `F2`, `ctrl \`, `F3`, `F4` | Details, list, select text, Dive |
| `ctrl g`, `ctrl t`, `?` | Vault graph, theme, all keys |

Not used: `ctrl b` (Herdr and tmux prefix), `ctrl v` (Windows Terminal paste).
Changed from `PLAN.md`: `F3` was the nav rail and now frees the mouse. `g` chords go, because typing in a room without a composer opens search.

## 7. Safety rules

The prototype's `--test` covers the rules marked ✓. The Rust version needs the same tests.

- ✓ `ctrl y` never sends email. Only a typed `/send` does. Pasting, clicking and completion do not.
- ✓ A decision applies only to a card on screen. In a list that hides it, or scrolled out of view, the key shows the card and changes nothing.
- ✓ The decision row is visible at every supported size.
- ✓ No answer to Dive in 15 s is a no.
- A card that appeared less than 0.6 s ago ignores keys, so it cannot catch a key meant for something else. In the prototype for Dive only; build it for every card.
- `/send` is bound to one `approval_id` and the draft's SHA-256. If the draft changes, ask again.
- Unchanged from `PLAN.md`: no "always" for Dive, frozen Dive seam, `.no_proxy()`, text sanitising, child terminal output only through a real emulator.

## 8. From the last project

| Keep | Drop |
|---|---|
| Click-only mouse mode (`?1000h ?1006h`) and an `F3` that is written on screen | Hover tracking, which breaks copy and paste |
| Synchronised frames and writing only changed cells | Hard-coded click areas; every drawn item registers its own |
| Streaming text that fades in | Emoji with uncertain width |
| Severed mouse bytes are discarded, never typed | A scrollbar that ignores where you clicked |

## 9. Work packages

See `orders/`. The new app is built beside the current one in `tui/desk/` and becomes the default in order 08.

**Needs backend work**

- **New coworker.** The GUI keeps custom coworkers in the browser's `localStorage`, so the terminal cannot see them. Both need a daemon endpoint. Until then, the terminal hides the button.
- **Coworker looks** are also stored in the browser. Same fix.
- **Linux terminal in Code.** The PTY is Windows-only today.

## 10. Decisions by the owner, 2026-12-27

1. Six rooms instead of 19 views: yes.
2. Faces in the terminal: yes. This replaces the exclusion in `PLAN.md`.
3. New coworker endpoint: later. The terminal hides the button until then.
