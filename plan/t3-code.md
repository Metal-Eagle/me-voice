# T3 Code in the Lab: one page, and more to do with it

Status: **built, released in 2.9.0** (22 December 2026, T3 Code 0.1.18-nightly.20261222).
Steps 1 to 4 and all eight extras. What still needs a try-out by hand is under "Not tested yet".

## Goal

1. A **T3 Code** switch on the Lab page. Switched on, a **T3 Code** page appears in the menu under Lab.
2. Every T3 option lives on that page and nowhere else.
3. me-voice knows what is going on in T3 Code, not only in the threads you dictated to.
4. Dictate to T3 Code on another machine.

**Done means:** the checks under each step pass, `scripts\build.ps1 -Test` is green, and there is a
screenshot of each changed page (`ME_VOICE_PAGE` + `ME_VOICE_SCREENSHOT`).

## Where the T3 options are now

| Now on | Option | Goes to |
|---|---|---|
| Behaviour | Send to T3 Code as me | T3 page |
| Shortcut → More shortcuts | Dictate to T3 Code (you use F6) | T3 page, with its own key button |
| Profiles → Insert text by | T3 native | T3 page: "When I dictate inside T3 Code" |
| Voice → Say out loud when | Sent, New chat, Working, Still working, Needs your OK, Question, Finished, Went wrong | T3 page |
| Voice → You can say | all seven answers (they only work on T3 threads) | T3 page |
| Voice → Conversation | Listen after speaking, Wait for an answer, Wait for quiet | T3 page |

Stays on Voice: the Kokoro voice itself, speed, volume, "Call me", pronunciations, the master
"Talk back" switch, "Listening stops", "Command Mode answers" and "Interrupt by talking" (it also
cuts off speech that has nothing to do with T3).

## The page

```
T3 Code                                            Connected · 0.1.18
----------------------------------------------------------------------
NOW          me-voice · Labs function          working 4 min    [Open]
             Webshop · Fix rounding             has a question   [Open]
             docs · Weekly notes                finished 10:42   [Open]

SENDING      Dictate to T3 Code                [ F6 ]
             When I dictate inside T3 Code     [ Paste         v ]
             Send as me                        (on)

UPDATES      Follow                            [ Threads I sent to v ]
             Sent / Working / Needs your OK... (on) (on) (on)   [play]

ANSWERS      Listen after speaking, wait, what you can say

MACHINES     This PC                           (step 4)
             Home                              answers now
```

## What T3 Code lets us do (checked on this PC)

| Fact | How it was checked |
|---|---|
| `t3 thread send` answers a thread that is waiting on one question; with several parts it refuses | tried in a throwaway thread |
| Approving a permission request from outside is still not possible | T3's own tool text: "this cannot approve a permission request" |
| 32 of the 79 questions stored here had 2 to 4 parts; me-voice reads out only the first | query on T3's database |
| Finding all running threads takes under 1 ms | query on T3's database |
| `t3 thread ...` has no option for another machine | its `--help` text |
| T3's MCP server has thread tools that take a machine (`environmentId`) | the tools in this session |
| That server needs a login. It offers a standard browser approval (OAuth with PKCE, no secret), meant for outside apps | 401 without login, plus its public metadata |
| No other machine is linked to this T3 yet | `t3 environment list` is empty |

## Steps

Each step is one reviewable change and can be released on its own.

### Step 1: the switch and the page (no new behaviour)

- [x] `settings.rs`: `lab.t3.on: Option<bool>` and `T3Settings::is_on()`. Not chosen yet = on when a
      T3 shortcut or a T3 native profile exists, else off. So F6 keeps working after the update.
- [x] `ui/settings/lab.rs`: the T3 Code experiment. Off Windows, or without T3 Code: greyed out with the reason.
- [x] `ui/settings/t3.rs` (new) and `mod.rs`: `Page::T3`, in the menu only while the switch is on, plus an icon in `theme.rs`.
- [x] Move the options from the table above. **Only the screens move**; the names in `settings.json` stay,
      so nothing has to be converted and an older version can still read the file.
- [x] `app/mod.rs`: switch off = no T3 shortcut, no thread watching, no T3 lines, and T3 native profiles type instead.
- [x] README and CHANGELOG.

Check: unit tests for `t3_on()` (new user, F6 user, T3 profile, explicitly off) and for "off registers no
T3 shortcut". By hand: with your settings F6 still works; switched off, F6 does nothing and no T3 option
is visible on any other page.

### Step 2: know what is in T3 Code

- [x] `t3_watch.rs`: `overview()` = top-level threads that run, wait for you or finished today, read-only from T3's database.
- [x] The NOW list, refreshed every 2 s while the page is open and never otherwise.
- [x] **Open** brings T3 Code to that thread. A `t3code://threads/<environment>/<thread>` link does that (tried).
- [x] **Follow**: "Threads I sent to" (as now) or "All my threads". All means the database is read all day, so it is off by default. Measured: 0.6% of one core (debug build).
- [x] Saying "status" covers everything on the list.

Check: tests on an in-memory database like the ones in `apps.rs`; the list matches T3's sidebar.

### Step 3: answer T3 questions by voice

- [x] Read out the options: "One: small fix. Two: rewrite." Answer with "one", "option two" or your own words.
- [x] Questions with several parts are asked one at a time.
- [x] No `$me ` in front of an answer. me-voice adds it to every message now, so also to answers.
- [x] Test in a throwaway thread what `t3 thread send` does with a question of several parts. If it can't
      answer those, that part waits for the connection from step 4.

Check: tests for choosing an option from speech (English and Dutch numbers); one real question of each kind.

### Step 4: other machines

**Built, but this test still has to be done**, because only you can approve the login and no machine is linked yet:
log in to T3's MCP server as "me-voice", list the threads of a linked machine, send one message. It has to answer:

- Does an outside app get the same thread tools, including `environmentId`?
- How long does the login last? There is no refresh token, so it may mean approving again.
- How fast is a send? The CLI answered in 0.7 s for a thread list.

Built for when the test works:

- [x] `app/t3_mcp.rs` (new): login in the browser, token in Windows Credential Manager (never in `settings.json` or the log), calls through `ureq`. No new dependency.
- [x] MACHINES on the T3 page: linked machines, and whether each answers now. Linking itself stays in T3 Code.
- [x] The listening card shows the machine with each remote thread: `Home · notes · Fix sync`.
- [x] Follow remote threads, so "finished" and questions are spoken for those too.

If it doesn't work: over SSH, `ssh <machine> t3 thread send <thread> -`. That needs SSH keys and `t3` on the
other machine, and a project folder per machine in the settings, because `t3 thread list` works per project.

Safety rules:

- me-voice only sends **messages to threads**, never shell commands.
- A remote thread is never picked by itself; you always press its number.
- If sending fails, the text stays on the card. It is never typed into whatever window is in front (the local fallback does that now).
- What the agent there may do is set by the access level you choose when linking, not by me-voice.

You need to do once: link the other machine in T3 Code (`t3 pair` there, `t3 environment link` here).

### Step 5: extras, all chosen and built, each with its own switch

| # | Feature | What it does | Size |
|---|---|---|---|
| A | Say where it goes | "To Webshop: fix the rounding test" picks the project or thread by name, no number key | medium |
| B | Take the selection along | Selected code or an error goes along with what you say | small |
| C | Start in a worktree, or with another model | "New chat in a worktree ..." (the CLI supports both) | small |
| D | What did I miss | "Briefing": finished, failed and waiting since you last asked | small, after step 2 |
| E | Three seconds to cancel | Escape stops a message before it leaves | small |
| F | Usage | Session and weekly limits on the page, and a spoken warning at 90% | small |
| G | Steer | "Stop, use the other file" reaches a running agent now instead of as its next turn | medium, after step 4 |
| H | One message, several threads | "To all: pull main first" | medium |

## Risks

- **T3's database is not a public interface.** It changed on 19 November and broke the thread list. Keep all
  queries in `apps.rs` and `t3_watch.rs`, and show "can't read T3 Code" on the page instead of an empty list.
- **T3 Code is a nightly build**, so CLI and MCP can change too. The page shows the T3 version, for bug reports.
- **Moving options confuses people who know the old place.** The Voice page gets one line pointing to the T3 page.

Undo: steps 1 to 3 change no stored settings except the new switch, so reverting the commit is enough. After
step 4, also remove me-voice under Authorized clients in T3 Code.

## Not tested yet

- Everything that needs the connection: the login itself, threads on other machines, questions with several
  parts, and "Hold on". Built from T3's tool descriptions; the replies may look different from what is expected.
- "To all" and a new chat in a worktree by voice (starting one in a worktree with `t3` itself works).

## Found on the way

- On the graphics card a very short clip also heard the end of the clip before it ("option two ask me now").
  In me-voice since 2.7.0. Fixed in `speech/transcriber.rs` by giving flash attention whole blocks of 256 frames.
- The watch started counting after a message was delivered, so a question asked right away was taken for an
  old one. It now counts from just before sending.

## Not in this plan

- Approving permission requests by voice: T3 Code has no way in for that.
- macOS: the T3 integration is Windows only today.
