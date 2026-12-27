# Changelog

## 2.13.0 - 2026-12-27

- New: two extra English models from FUTO on the Speech page, **ASR4ALL medium** (215 MB) and **ASR4ALL large** (375 MB). They add punctuation and capitals by themselves. English only; your current model stays the default.
  - They don't use the word list on the Words page as a hint while listening. Replacements and snippets still work.
- Includes everything from 2.11.0 and 2.12.0 below (they were not published on GitHub): **Weak microphone** on the Lab page, and **Fix last dictation** remembers the names you correct.

## 2.12.0 - 2026-12-23

- New: **Fix last dictation** learns by itself. Correct a misheard name, click **Paste fixed text**, and me-voice remembers it for next time. A small note says what was remembered, with **Undo**.
  - It still asks for ordinary words, capitals only and numbers, and when you use the old word in other dictations too. A rewritten sentence teaches nothing by itself.
- Includes everything from 2.11.0 below (it was not published on GitHub): **Weak microphone** on the Lab page, for a laptop with a noisy or soft microphone.

## 2.11.0 - 2026-12-23

- New (Lab): **Weak microphone**, for a laptop with a noisy or soft microphone. me-voice now hears when you pause through fan noise and hiss, so silence is trimmed, text comes while you talk and it stops after silence again. **Test my microphone** says what is wrong with it: too soft, too loud or too much noise.

## 2.10.0 - 2026-12-23

- Changed: **AI** is now an experiment on the Lab page. Switched on, the **AI** page appears in the menu. It stays on if you already use an AI provider, or screen or clipboard context; off means no AI shortcuts and no AI options in profiles.
- Faster: what you said is already transcribed during a short pause, so the text is often ready when you press stop. How much depends on the pause: with 0.35 to 0.5 s before stop the wait went from 0.22 to 0.07 s. Without a pause nothing changes.
- Fixed (T3 Code): me-voice could get stuck for seconds while T3 Code's database was locked. When it still gets stuck, the log now says for how long and at what.
- Fixed: an image or copied files on the clipboard come back after a dictation, like text already did.
- Fixed: half-filled snippets and voice commands were dropped on Save without a word. They now stay on the page, and the window says that they aren't saved yet. The same goes for a phrase that is used twice.
- Fixed: a typo in `settings.json`, `dictionary.json` or `commands.json` meant that the next Save wiped the file. The old one is now kept as `<name>.broken`.
- Fixed: real words were removed as filler words: "er" and "um" in other languages than English, and "mm" in "5 mm".
- Fixed: when the last part of a dictation failed, the rest was lost too.
- Fixed: "Paste last dictation" didn't have a spoken reply to T3 Code that couldn't be sent.
- Fixed: "Fix last dictation" could overwrite words that were changed in Settings meanwhile.
- Fixed: a rare word could crash the voice, and long answers that were read out stayed in memory.
- Fixed: "free memory after 0 minutes" did nothing after a cancelled dictation or a spoken reply.

## 2.9.1 - 2026-12-22

- Fixed: downloading **Parakeet** failed with a checksum error, because its files on Hugging Face were replaced. me-voice now downloads a fixed version.
- Removed: the two **Whisper large-v3 turbo** models. If you used one, choose another model on the Speech page; **Multilingual 244** is a fast choice for Dutch. The old model files stay on your disk until you delete them.

## 2.9.0 - 2026-12-22

- New (Windows): **T3 Code** on the Lab page. Switched on, a **T3 Code** page appears in the menu with everything about T3 Code in one place. It is on by itself if you already dictate to T3 Code; off means no T3 shortcut, no updates and no T3 options.
  - The options for T3 Code moved there from Shortcut, Behaviour, Voice and Profiles. Your choices are kept.
  - **Now**: the threads that run, wait for you or finished today, with a button that opens the thread.
  - Extras, each with its own switch: say where it goes ("To Webshop: fix the rounding test"), send the selected text along, say how a new chat starts ("New chat in a worktree with opus: ..."), hear the options of a question and answer "option two", "What did I miss", three seconds to cancel a message, speak up while an agent works ("Hold on, ..."), and "To all: ...".
  - **Follow all my threads** (off by default): also hear about threads you started by hand.
  - **Usage**: your limits, with a warning when one is 90% used.
  - **Connection** (try-out): approve me-voice once in the browser for threads on other machines, questions with several parts, and speaking up while an agent works.
- Changed: an answer to a T3 question no longer starts with "$me".
- Fixed (graphics card): a very short dictation could end with words from the dictation before it, or repeat itself.

## 2.8.0 - 2026-12-22

- New: **Lab** page with experiments, all off until you switch them on. **Give feedback** opens a GitHub issue with the experiment filled in; nothing is sent by itself.
  - **Code words**: "camel case user name" becomes `userName`; also snake, kebab and Pascal case.
  - **Quiet voice**: boosts soft speech, so you can talk quietly.
  - **Voice notes**: a shortcut adds what you say to a Markdown file, with the time.
  - **Read selection aloud**: a shortcut reads the selected text with the Kokoro voice (English).
  - **Try again, better**: a shortcut redoes the last dictation with a larger model and replaces the text.
  - **Say the format**: pause, then end with "as an email", "as a list" or "in English" and the AI rewrites it.
  - **Pause music** (Windows): pauses what other apps play while you dictate, and resumes it afterwards.

## 2.7.1 - 2026-12-22

- Much faster (Windows): speech recognition runs on your graphics card when the PC has a separate one, up to about 28× faster. See 2.7.0 below for the details.
- Includes everything from 2.7.0 and 2.6.1 below (neither was published: the 2.7.0 Windows build failed on GitHub). No other app changes.

## 2.7.0 - 2026-12-22

- Much faster (Windows): speech recognition runs on your graphics card when the PC has a separate one (NVIDIA, AMD or Intel Arc). On a laptop with an NVIDIA RTX card, 25 seconds of speech took 0.24 s instead of 3 s with Multilingual 244 (about 12× faster), and 0.28 s instead of 7.9 s with Whisper large-v3 turbo (about 28×). That makes the large, most accurate models quick enough for everyday dictation.
- A built-in graphics chip is not used: it was slower than the processor. Without a separate graphics card, or without a graphics driver, me-voice uses the processor as before. The log shows which one it uses.
- Includes everything from 2.6.1 below (it was not published on GitHub).

## 2.6.1 - 2026-12-22

- Fixed (Windows): clicking the tray icon opens settings every time. The click also opened the right-click menu, which took the focus away; clicks right after closing settings were ignored; and a click could wait for the speech model to load.
- New (Windows): settings opens on the screen where you clicked the tray icon, in the size you gave it.
- Faster: the tray icon and shortcuts keep responding while the microphone opens, T3 Code's threads are looked up or a model loads. Dictating to T3 Code starts listening without waiting for the thread list.
- Faster: the settings window reads your history and microphones after it has opened, and only draws the part of a long history you can see.
- Fixed: Escape while a T3 dictation is being transcribed really drops it.
- Tidier settings: labels line up with their controls, switches that are off are easy to see, and the two Whisper large-v3 turbo models say how they differ.

## 2.6.0 - 2026-12-21

- Faster: your speech model is loaded when me-voice starts, so the first dictation no longer waits for it (about 0.3 s saved with Multilingual 244).
- Faster: the FUTO models only process the audio you actually recorded, plus a small margin, so a short dictation is about 10–15% quicker.
- Faster: the overlay appears instantly. Its window and fonts are kept instead of being rebuilt on every press.
- Faster: the start beep, stopping the microphone and pasting take less time, and short sentences are transcribed during a pause instead of after you stop.
- Fixed the Windows build on GitHub (clang-cl).

## 2.5.0 - 2026-12-21

- Faster: speech recognition is much quicker. Whisper large-v3-turbo transcribes a short dictation about 3–4× faster (6–9 s down to about 2 s), the FUTO models 15–35% faster, and the first dictation after start no longer waits for extra memory to be set up.
- Faster: the live preview keeps up while you talk. It uses the smallest downloaded model that fits your language when your chosen preview model isn't on this PC, stops as soon as you stop talking, and skips silence.
- Faster on slower computers: me-voice uses only the fast cores on newer Intel CPUs and splits long dictations at a short pause, so each piece is ready sooner.
- Faster (macOS): speech recognition uses the GPU (Metal) on Apple Silicon.
- Includes everything from 2.4.5 and 2.4.6 below (neither was published on GitHub).

## 2.4.6 - 2026-12-18

- New: **Send to T3 Code as me** (Behaviour page, on by default). Messages me-voice sends to a T3 thread now start with `$me`, so the agent reads them as yours instead of "sent through T3 Code's tools, not by the user". Slash commands such as `/compact` are sent unchanged. Turn it off to send your words exactly as spoken.

## 2.4.5 - 2026-12-08

- Fixed: your shortcuts work again while T3 Code is in front. Newer T3 Code builds take keys such as F5 and F6 before Windows passes them on; me-voice now catches its own shortcuts first, for every key you set.
- Fixed: you can set a shortcut with Shift, Ctrl, Alt or the Windows key again (Shift+F5, say). Pressing the modifier ended the capture straight away and gave "Shift+ShiftLeft is already used by another app".
- Fixed: **Dictate to T3 Code** offered only threads you opened before 19 November. Newer T3 Code builds log thread visits under another name; me-voice reads both again, and leaves out subagent threads.

## 2.4.4 - 2026-11-25

- Fixed (macOS): me-voice sometimes quit unexpectedly while pasting, often when you switched windows before the text was in. Pasting, undo ("scratch that") and copying the selection now press their shortcut on the app's main thread, which macOS requires. Other keyboard layouts such as AZERTY and Dvorak keep working.

## 2.4.3 - 2026-11-25

- Fixed: the dictation shortcut stopped working after you clicked a shortcut button in Settings and then clicked away. Capturing a new shortcut now ends when the settings window loses focus or you change page, and your shortcuts work again right away.

## 2.4.2 - 2026-11-21

- Fixed: a black console window no longer flashes on Windows when the settings open, or when you turn **Start at login** on or off. me-voice now changes the start-at-login entry directly instead of running `reg.exe`.

## 2.4.1 - 2026-11-20

- New: **Download button for the Kokoro voice** (Voice page). When Kokoro Â· Heart isn't on this PC yet, click Download: the model, the Heart voice and the pronunciation dictionaries (332 MB) are fetched with a progress bar and checked against their checksums.
- Includes everything from 2.4.0 below (2.4.0 itself was never published: its Windows build failed on GitHub).

## 2.4.0 - 2026-11-20

Faster on slower computers: much less waiting after you stop talking.

- New: **Transcribe while you talk** (Speech â†’ Speed, on by default). Each pause is turned into text while you keep talking, so only the last bit is left when you stop. On an older laptop a 22-second dictation went from about 16 s of waiting to well under a second.
- New: **Low-power mode** (Speech â†’ Speed). Keeps the model loaded, updates the live text less often, skips the AI polish and doesn't prepare the voice while you talk.
- New: **CPU threads** setting. Automatic now uses about one thread per physical core, which is faster on laptops with hyperthreading.
- The speech model starts loading the moment you start talking, instead of when you stop.
- The live text slows down by itself on slow computers, so it never keeps the processor busy non-stop, and it waits while finished sentences are transcribed.
- Whisper reuses its working memory between runs instead of setting it up each time.
- The log now shows where the time goes (model load, waiting, each piece, the last bit).

## 2.3.1 - 2026-11-11

- Rebuild of 2.3.0 (pronunciations): the macOS build now runs on GitHub's current macOS machines, so this release ships for both Windows and macOS.

## 2.3.0 - 2026-11-11

- New: Pronunciations (Voice page). Tell the voice how to say words it gets wrong, one per line, e.g. `W.O.R.D = word`. Lower case is read as a word instead of letter by letter.

## 2.2.0 - 2026-11-06

- New: Do not disturb. Add an extra shortcut with **Do not disturb on/off**, or run `me-voice dnd on|off|toggle|status` from a script or automation. While it's on, me-voice doesn't talk (no T3 Code updates, no spoken replies); dictation keeps working. A notification shows when it switches.

## 2.1.3 - 2026-11-04

- Fixed (Windows): T3 Code updates no longer talk through a Teams (or other) call. While another app has the microphone open, updates wait until the call ends; "still working" lines are skipped.

## 2.1.2 - 2026-11-04

- Rebuild; no app changes.

## 2.1.1 - 2026-11-04

- Rebuild of 2.1.0; no app changes. Removed a stray worktree link from the repository.

## 2.1.0 - 2026-11-04

- New (Windows): "Wait for quiet" on the Voice page (off by default). While another app plays sound, like music or a call, T3 Code updates (working, still working, needs your OK, question, finished, error) wait until it stops, at most 10 minutes, instead of talking over it.

## 2.0.2 - 2026-11-04

- Fixed (Windows): a console window showing "could not register shortcut F5 ... app initialized" no longer opens at login. It came from a development build that had added itself to start at login; me-voice now removes that entry, and development builds can't add it any more.

## 2.0.1 - 2026-11-03

- Fixed: words Kokoro doesn't know are sounded out as words instead of spelled letter by letter. Only short all-caps abbreviations (GPT) and letters mixed with digits (T3) are still spelled.

## 2.0.0 - 2026-11-03

- New: **me-voice talks back.** It uses Kokoro (Heart voice, full quality), running on this PC, to tell you what's happening. Everything is set up on the new **Voice** page: voice, speed, volume, how it addresses you ("sir", "ma'am" or a name you type), and a switch and play button for every line it can say.
- New: after you dictate to T3 Code, it says "Message sent" or "New session started". It then follows that thread and says when the agent is working, still working (named per thread, every 1, 2 or 5 minutes, or never), needs your OK, has a question (read out), is finished, or ran into an error.
- New: after a question or "Finished" it listens for a short answer. "Yes" or "read it" reads the answer in short pieces, "more" goes on, "repeat", "stop", "status" (which threads are busy) and "no" or "that's all" do what they say. Anything else is sent as your next message to the same thread. Pressing the shortcut while it talks cuts it off.
- New: an optional spoken stop sound ("Got it, sir.") instead of the beep, under Voice â†’ Listening stops.
- Note: approving a T3 request by voice isn't possible, because T3 Code has no way for another program to do it. Approve in T3 Code.

## 1.7.0 - 2026-10-28

- Fixed: dictating inside T3 Code now picks the thread you are looking at, read from T3's window, instead of the one you opened first. A thread that isn't among the recent ones is added to the top of the card. If T3's window doesn't say which thread it shows, nothing is picked and the card waits for a number key.

## 1.6.0 - 2026-10-28

- Changed: when dictating to T3 Code from another program, no thread is picked until you press a number key, and nothing is sent until you do. If you're done talking without picking, the card stays open ("Pick a thread") and the text goes to the thread you then pick; after 30 seconds without a pick, or on Escape, it is dropped.
- New: dictating inside T3 Code picks the thread open there right away, so the text is sent to it as before. 1â€“6 or 0 still send it elsewhere.

## 1.5.1 - 2026-10-28

- Fixed: threads started through T3 Code's own tools (their id starts with `mcp:`) were missing from the thread list on the listening card, so it didn't match T3. Threads in deleted projects are left out too.
- New: each thread on the card shows its project's name before the thread title.

## 1.5.0 - 2026-10-28

- New: when dictating to T3 Code, the listening card lists the threads you opened most recently, with the one the text will go to highlighted. Press 1â€“6 (top row or numpad) while talking to send it to a different thread instead. Press 0 to start a new thread: the list switches to your recent projects (the current thread's project is picked), and 1â€“6 picks another one; 0 again goes back to the threads. The number keys are only taken over while you dictate to T3.

## 1.4.0 - 2026-10-27

- New: **Dictate to T3 Code**, a new action for an extra shortcut under Settings â†’ Shortcut â†’ More shortcuts. Give it its own key (F6, say) and keep F5 for normal dictation: what you say on that key goes straight to the T3 Code thread you opened last, from whatever program you are in. "New chat" still starts a new chat in the same project, and if T3 Code can't take it the text is typed instead.

## 1.3.1 - 2026-10-27

- Fixed: macOS can start again after a normal quit or a crash. Stale IPC sockets are recovered without replacing a live listener, and Unix instances use sockets scoped to their data folder.
- Fixed: saving settings during a dictation preserves its active profile, transcription options and insertion behaviour. Shortcut changes wait until the app is idle.
- Fixed: late live-preview results from a cancelled recording cannot replace the next recording's words or stop it with an old voice command.
- Fixed: the macOS tray icon is created only after the native event loop starts. Initialization failures are logged and reported instead of looking like a successful launch.
- Fixed: Start at login now registers a per-user macOS LaunchAgent, with separate development-instance registration and visible errors if registration fails.
- Fixed: macOS foreground-app detection enables automatic app profiles and per-app statistics. Profile names on Mac no longer gain a Windows .exe extension.
- Fixed: Clear in Dictate paragraph discards the current audio segment, old live previews and queued transcription results, so deleted words and old send commands cannot come back.
- Internal: added regression coverage and a macOS packaged-app smoke test for startup, quit and restart after a forced exit.

## 1.3.0 - 2026-10-27

- New: **T3 native** under Settings â†’ Profiles â†’ **Insert text by**, offered only on a profile for T3 Code, when it's installed on this computer. That profile then sends what you dictate straight to the T3 Code thread you opened last, as its next message, without pasting. Start with "new chat" (or "nieuwe chat") to start a new chat in the same project instead, with the rest as its first message. If T3 Code can't take it, the text is typed instead.
- When text is typed out instead of pasted, line breaks go in as Shift+Enter. Saying "new line" no longer sends a chat message or a prompt halfway through.
- Fixed: on Settings â†’ Words the snippet boxes were squashed to the width of their headings, and remove buttons there and next to a profile's apps showed an empty box. The voice-command table no longer makes the page wider than the window, which cut off the stop and send word boxes.
- Internal: a build warning about an unused import is gone.

## 1.1.0 - 2026-10-27

- Snippets now live in dictionary.json next to words and replacements. An existing snippets.json is merged in automatically (kept as snippets.json.bak).
- The snippet table on Settings â†’ Words matches the voice-commands table.

## 1.0.0 - 2026-10-26

- First public release, licensed under MIT.
- Updates no longer need a GitHub login: they come from the public repository.
- Privacy information explains optional AI providers, screen context and update checks.
- Windows and macOS release builds run the test suite before packaging.
- The macOS app uses an independent bundle identifier.

## 0.11.0 - 2026-10-23

- New: an **Updates** row on Settings â†’ About. **Check now** looks for a new version, and **Install now** downloads and installs it.
- Updates read your GitHub login straight from the Windows Credential Manager instead of running Git.

## 0.10.0 - 2026-10-23

- New: automatic updates. me-voice checks for a new version a minute after it starts and then every 6 hours, downloads it in the background, shows a notification and installs it once you're not dictating. It restarts by itself afterwards.
- New: **Check for updatesâ€¦** in the tray menu, and an **Automatic updates** switch in Settings â†’ Behaviour.
- Updates use the GitHub login Git has saved on this computer, because the repository is private.
- Internal: the source code is grouped into folders and the build scripts moved to `scripts/`.

## 0.9.1 - 2026-10-23

- Fixed: the 0.9.0 Windows installer crashed a few seconds into dictating on processors without AVX-512. The speech engine is now built for any processor with AVX2.
- Fixed: clicking the tray icon several times opened several settings windows behind other windows. A click now brings the open settings window to the front.
- New: right-click menus. Text boxes have Cut, Copy, Paste and Select all, and selected text (such as in History) has Copy. Ctrl+C, Ctrl+X and Ctrl+V work in text boxes too.

## 0.9.0 - 2026-10-23

- New: **AI clean-up**. Let a local AI server (Ollama, LM Studio) or the Claude CLI fix grammar and punctuation after you dictate. Off by default; set it up under Settings â†’ AI.
- New: **Command Mode**. Select text, hold the Command shortcut and say what to do with it ("make this shorter", "translate to Dutch").
- New: **screen context**. The app name, window title and text near the cursor help spell names right.
- Faster AI: the AI is started while you speak, so the text is ready sooner after you stop. The Claude CLI also starts without your MCP servers and skills.
- New: a macOS build for Apple silicon.

## 0.8.0 - 2026-10-22

- New: **Dictate paragraph**. Add an extra shortcut with the action "Dictate paragraph" and a window opens that shows what you say as you speak. Lock in each sentence by saying "new line", pausing for the set time (default 1.5 s) or pressing the shortcut again. Then paste the whole paragraph, copy it, or clear it.
- New: say "scratch that" to remove the last line; end a sentence with "stop" or "send" to paste.
- New: Settings â†’ About shows these release notes.
