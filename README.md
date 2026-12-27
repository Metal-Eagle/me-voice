# me-voice

Offline voice-to-text dictation. Press a shortcut, talk, and the text is pasted where your cursor is.
Speech is transcribed on your device with downloaded [FUTO Whisper ACFT](https://keyboard.futo.tech/voice-input-models) models.

Dictation audio and text are not sent to me-voice servers. Optional AI clean-up and Command Mode send dictated text to the provider you choose: a local server, a remote server you explicitly allow, or Anthropic through the Claude CLI. If screen context is enabled, that context is sent to a local AI server; it is sent to Claude only when **Send context to Claude** is enabled. me-voice also contacts GitHub to check for updates when automatic updates are on or you check manually, and downloads speech models from their configured hosts.

When it isn't dictating, the app sleeps: it measured **0 ms CPU over 10 seconds and about 3 MB of RAM** on Windows.

## Installing

Run `me-voice-setup-<version>.exe` (build it with `.\scripts\build.ps1 -Installer`, see below).

- Installs for your user only, so no admin rights are needed. It goes to `%LOCALAPPDATA%\Programs\me-voice`.
- Adds Start Menu shortcuts for **me-voice** and **me-voice settings**.
- Optional: start when you sign in to Windows, and a desktop shortcut.
- The speech model isn't included, which keeps the installer at about 5 MB. On first start the settings window opens: click **Download** on the **Speech** page.
- The app used to be called **mc-voice**. Installing me-voice removes the old install, its shortcuts and its start-at-login entry, and on first start your settings, history and models move from the `mc-voice` folders to the `me-voice` ones.
- Updates: me-voice checks GitHub a minute after it starts and then every 6 hours. A new release is downloaded and installed in the background, with a notification, and the app restarts by itself (never while you're dictating). Use **Check for updates…** in the tray menu to check right away, or turn it off with **Automatic updates** in Settings.
- To uninstall, use Windows **Settings → Apps → Installed apps → me-voice**. Your settings and downloaded models are kept. Delete `%APPDATA%\me-voice` and `%LOCALAPPDATA%\me-voice` to remove them too.

## Using it

| Action | How |
|---|---|
| Start dictating | Press **F5** (tray icon dot turns red) |
| Stop and paste | **Tap** the shortcut again, or **hold** it while talking and let go (depends on **How it works**, see below) |
| Dictate with a profile | Press an extra shortcut set to **Dictate with profile** (Shortcut page) |
| Paste the last dictation | Press an extra shortcut set to **Paste last dictation** |
| Fix the last dictation | Press an extra shortcut set to **Fix last dictation**. A misheard name you correct is remembered when you paste the fixed text, with an **Undo**; for other changes you choose |
| Do not disturb | Press an extra shortcut set to **Do not disturb on/off**, or run `me-voice dnd on` / `off` / `toggle` / `status` (handy for automations). While on, me-voice doesn't talk: no T3 Code updates, no spoken replies. Dictation keeps working |
| Dictate a paragraph | Press an extra shortcut set to **Dictate paragraph**: a window opens that shows everything you say (see below) |
| Cancel | **Esc** while recording |
| Settings | Click the tray icon, or right-click → **Settings…** |
| Quit | Right-click the tray icon → **Quit** (closes everything, including the settings window) |

Tray icon dot: orange = ready, red = listening, yellow = transcribing.

While listening you hear a short rising beep and a small card appears at the top of the screen. Its top line shows the status (LISTENING, TRANSCRIBING, PASTED) with a live sound wave; below it are the words as they are recognised, then the final text for a moment after it's pasted. A falling beep means it stopped. The pill never takes focus, so the text still goes into your app, and clicks pass through it. Turn the beeps off under **Behaviour → Sounds**.

Only one me-voice runs at a time: starting it again opens the settings window, and opening settings again brings the existing window to the front. On Windows it opens on the screen where you clicked. (The settings window is its own small process that exists only while it's open; Quit closes it too.)

On first start, if the model isn't there yet, the settings window opens. Download it on the **Speech** page.

### Dictating a paragraph

Add an extra shortcut with the action **Dictate paragraph** (Shortcut page). Pressing it opens a window and starts listening. You see two things: **Your paragraph** (the finished lines, editable) and **Saying now** (the words as you speak them).

Say a sentence, then lock it in, and it is transcribed and added under the previous line:

- say **"new line"** (or "nieuwe regel") at the end of the sentence,
- or pause for the set time (default 1.5 s, change or switch off with the slider),
- or press the paragraph shortcut again, or click **New line**.

Click **Paste** (or Ctrl+Enter) to paste the whole paragraph where your cursor was, **Copy** to put it on the clipboard, **Clear** to start over, **Esc** or **Cancel** to throw it away. Saying only "scratch that" removes the last line; ending a sentence with "stop" or "send" pastes.

### Settings window

A menu on the left with these pages:

- **Dashboard**: how much faster than typing you are, speaking time vs. typing time, time saved, words captured, sessions, average words per minute, words per session a 30-day trend chart (hover for a day's count) and where you dictate (words per program over 30 days; only the program name is stored, never window titles). Set your typing speed here (default 40 wpm); typing time is your words at that speed.
- **History**: every dictation with date, word count and length, newest first. Search, copy a dictation, or clear the history. Switch off "Keep the text" to store only the numbers.
- **Shortcut**: dictation shortcut, how it works, cancel key, hold threshold. Click the shortcut button and hold your keys: the button shows live which keys it sees (e.g. `Ctrl + Alt + …`), and the shortcut is set when you press the last, non-modifier key.
  - **How it works**: *Hold or tap* (default) starts on press; a quick tap keeps listening until you tap again, and holding it while talking stops when you let go. *Hold only* listens while the key is held and stops when you let go. *Tap only* toggles on each press and ignores releases. The hold threshold applies to *Hold or tap* only.
  - **More shortcuts**: add extra shortcuts that work like the dictation shortcut but do something else: *Dictate with profile* dictates with the profile you name, *Paste last dictation* pastes the previous text again, and *Fix last dictation* opens the fix window. A shortcut that equals the dictation shortcut or another extra one shows a warning and should be changed.
- **Speech**: microphone (or the system default), model, download status, language, the **live preview model**, and **Speed**: transcribe while you talk, low-power mode for slower computers, and CPU threads. If the chosen microphone is unplugged, the system default is used.
- **Behaviour**: paste via clipboard (default) or type out; free memory after N minutes idle; beeps; start at login.
- **Words**: add, edit and remove snippets right in the window; dictionary words (one per line); filler-word removal; spoken formatting.
- **Lab**: experiments, all off by default. They may change or disappear; the ones people like move to a normal page.
  - *Code words*: "camel case user name" becomes `userName` (also snake, kebab and Pascal case). A name ends at "end case", at punctuation, or at a word such as "and" or "then".
  - *Quiet voice*: boosts soft speech before it is transcribed.
  - *Weak microphone*: for a laptop with a noisy or soft microphone. It learns the noise while you talk and makes the moments without speech silent, so trimming, live text and stopping after silence work through fan noise and hiss. Your voice itself is not changed, so it doesn't make a badly heard word clearer. The *Silence level* on the Behaviour page is not used while it is on. **Test my microphone** records five seconds (not saved) and says whether it is too soft, too loud or noisy.
  - *Voice notes*: a shortcut adds what you say to a Markdown file (default `me-voice notes.md` in Documents).
  - *Read selection aloud*: a shortcut copies the selected text and reads it with the Kokoro voice (English). Press it again to stop.
  - *Try again, better*: a shortcut transcribes the last dictation again with a larger model and replaces the pasted text. Press it before you type anything else. The audio stays in memory only.
  - *Say the format*: pause, then end with "as an email", "as a list", "in English" or "in Dutch", or say "format as a list" without a pause. Needs AI to be on, with a provider.
  - *AI*: adds the **AI** page below to the menu.
  - *T3 Code* (Windows): adds the **T3 Code** page below to the menu.
- **AI** (only while it is on in the Lab; whoever already used it keeps it on): the provider (a local server or the Claude CLI), clean-up of every dictation and its style, and what is read from the screen as context. The *AI command on selection* shortcut and the AI options of a profile also appear only while it is on. Off means nothing is sent to an AI and nothing is read from the screen.
- **T3 Code** (only while it is on in the Lab): everything about T3 Code in one place.
  - *Now*: the threads that run, wait for you or finished today. **Open** shows the thread in T3 Code.
  - *Sending*: the **Dictate to T3 Code** shortcut works from any program; the card lists your threads and a number key picks one, 0 starts a new one. Also here: what happens when you dictate inside T3 Code itself, and **Send as me** (on by default), which starts messages with `$me` so the agent reads them as yours.
  - *Extras*, each with its own switch: "To Webshop: fix the rounding test" picks the project or thread by name; selected text goes along; "New chat in a worktree with opus in Webshop: ..." starts a chat that way; a question is read out with its options and you answer "option two" or in your own words; "What did I miss" tells what finished, failed or waits; every message waits three seconds so the cancel key can stop it; "Hold on, ..." reaches an agent while it works; "To all: ..." goes to every thread that is working.
  - *Say out loud when…* and *You can answer*: the spoken updates and what you can say back. **Follow → All my threads** also reports on threads you started by hand.
  - *Connection and other machines*: **Connect** asks for your approval in the browser. Needed for threads on other machines, questions with several parts, and "Hold on". Link the other machine in T3 Code first (`t3 pair` there, `t3 environment link` here). me-voice only sends messages and answers, never commands. The approval is kept in Windows Credential Manager.
  - *Usage*: your limits, with a warning when one is 90% used.
  - *Pause music* (Windows): pauses what other apps play while the microphone is open.
  - *Give feedback* opens a new GitHub issue in your browser with the experiment, the me-voice version and the operating system filled in; you post it yourself.
- **About**: version, plus buttons to open the models and settings folders.

The window can be resized; on narrow widths each setting's control moves under its description. Click **Save** (or press **Ctrl+S**) to apply. A dictation already in progress keeps its profile and settings until it finishes; updated shortcuts are registered once it is idle.

### Words: dictionary, snippets and clean-up

Edit snippets and dictionary words on the **Words** page. They are stored in the settings folder (`%APPDATA%\me-voice\config` on Windows), so you can also edit the files:

- `dictionary.json`: names and terms to spell exactly, plus replacements.
  ```json
  { "words": ["Kubernetes", "Anna"], "replacements": { "cuber netties": "Kubernetes" } }
  ```
- `snippets.json`: say the phrase, get the text. If the whole dictation is the phrase, only the snippet is inserted.
  ```json
  { "my sign off": "Kind regards,\nAlex" }
  ```
- `commands.json`: your own voice commands. Say the phrase anywhere in a dictation and the text is inserted instead. Use `\n` for a line break.
  ```json
  { "my address": "Main Street 1\nAmsterdam" }
  ```
- **Filler words** ("um", "uh", repeated words) are removed.
- **Spoken formatting** (English, or Dutch when the language is Dutch) becomes the real thing:
  - "new line" / "nieuwe regel", "new paragraph" / "nieuwe alinea"
  - "full stop" / "punt", "comma" / "komma", "question mark" / "vraagteken", "exclamation mark" / "uitroepteken", "colon" / "dubbele punt"
  - "bullet point" / "opsommingsteken" starts a new line with "- "
  - "open quote" … "close quote" / "aanhalingsteken openen" … "aanhalingsteken sluiten" put the words in quotes
  - "all caps" word / "hoofdletters" word capitalises the next word
- **Whole-dictation commands**: saying only "scratch that" / "weg ermee" undoes the previous paste (Ctrl+Z) and pastes nothing. "send" / "enter" and "stop" at the end are listed on the same table.

### History and dashboard data

Each dictation is added to `%LOCALAPPDATA%\me-voice\data\history.jsonl` (time, length, word count and, unless switched off, the text), plus the name of the program it went into (e.g. `ms-teams.exe`, never the window title). It never leaves your computer.

### Test switches (environment variables)

For development and speed testing; none of these are needed for normal use.

| Variable | Effect |
|---|---|
| `ME_VOICE_HOME` | Keep settings, models, history and log in this folder |
| `ME_VOICE_DEV=1` / `0` | Force the dev instance on or off |
| `ME_VOICE_TEST_WAV` | Play this 16 kHz WAV as if it were the microphone |
| `ME_VOICE_NO_INSERT=1` | Don't paste (for automated tests) |
| `ME_VOICE_MODEL` | Model id for `transcribe` |
| `ME_VOICE_THREADS` | Number of CPU threads |
| `ME_VOICE_FLASH=1` | Flash attention (measured slower on CPU) |
| `ME_VOICE_FALLBACK=1` | Whisper's temperature fallback (off: it re-decodes and stumbles) |
| `ME_VOICE_SCREENSHOT` | Settings window only: save it to this `.bmp` file once it has drawn, print how long drawing took, then close (with `ME_VOICE_PAGE=speech` etc. to pick the page) |

### Portable or test setup

Set `ME_VOICE_HOME` to a folder to keep settings, models, history and the log in that folder instead of the standard locations.

## Troubleshooting

The app writes a short log to `%LOCALAPPDATA%\me-voice\data\me-voice.log`. It records whether the shortcut was registered, every shortcut press and release, when listening started, and how many characters were transcribed. The log never contains the transcribed text.

## Building

### Windows (one-time setup)

You need:

1. **Rust**: `winget install --id Rustlang.Rustup -e`
2. **Visual Studio** or **Build Tools** with the "Desktop development with C++" workload
3. **CMake**: `winget install --id Kitware.CMake -e`
4. **LLVM** (for libclang): `winget install --id LLVM.LLVM -e`

Restart your terminal (or VS Code) after installing.

### Build and run

Always build through `scripts\build.ps1`. It loads the Visual Studio build environment that whisper.cpp needs, and passes the compiler optimisation flags (`/O2`) that the whisper build otherwise drops on Windows. A release built with plain `cargo build --release` transcribes 5-10x slower.

```powershell
.\scripts\build.ps1             # debug build   -> target\debug\me-voice.exe
.\scripts\build.ps1 -Release    # release build -> target\release\me-voice.exe (about 9 MB, no console window)
.\scripts\build.ps1 -Test       # unit tests
.\scripts\build.ps1 -Installer  # release build + installer -> installer\output\me-voice-setup-<version>.exe
```

**GPU (Windows):** with the Vulkan SDK installed and `VULKAN_SDK` set, `build.ps1` builds with GPU support. Speech recognition then runs on a separate GPU (NVIDIA, AMD, Intel Arc cards), up to about 30x faster than on the CPU (more for bigger models); a built-in GPU is skipped because it was slower than the CPU. Without a separate GPU or a Vulkan driver the app uses the CPU. Use SDK 1.4.335.0 (`winget install --id KhronosGroup.VulkanSDK -e --version 1.4.335.0`): newer SDKs fail to build this whisper.cpp. The log shows `speech engine on the GPU (...)` or `on the CPU`.

The installer needs [Inno Setup](https://jrsoftware.org/isinfo.php): `winget install --id JRSoftware.InnoSetup -e`.
The installer script is [`installer/me-voice.iss`](installer/me-voice.iss). The version comes from `Cargo.toml`.

The first build takes several minutes because it compiles whisper.cpp. Later builds are quick.

Run it:

```powershell
.\target\release\me-voice.exe
```

### Making a release

A release is the optimised app plus the installer you give to others (or install yourself).

1. **Bump the version and write the release notes:**
   ```powershell
   .\scripts\release.ps1 -Bump minor    # or major / patch
   ```
   This updates `Cargo.toml` and `Cargo.lock` and adds a section to [`CHANGELOG.md`](CHANGELOG.md) from the commit subjects since the last `v*` tag. Edit the notes, commit, then tag the release (`git tag v<version>`) so the next run only lists newer commits. `.\scripts\release.ps1 -Notes` just prints the notes. The installer file name and the version shown under Settings → About both come from `Cargo.toml`.
2. **Run the tests:**
   ```powershell
   .\scripts\build.ps1 -Test
   ```
3. **Close me-voice** if it's running from `target\release` (right-click the tray icon → **Quit**, or `me-voice quit`). Otherwise Windows locks the exe and the build fails with "Access is denied".
4. **Build the release and the installer:**
   ```powershell
   .\scripts\build.ps1 -Installer
   ```
   This makes an optimised build (link-time optimisation, debug symbols stripped, no console window) and then the installer.
5. **The result:**
   - `target\release\me-voice.exe`: the app itself (about 9 MB). It runs on its own; the model downloads on first start.
   - `installer\output\me-voice-setup-<version>.exe`: the installer (about 5 MB) to share or run.
6. **Check it:** run the installer, start me-voice from the Start Menu and dictate a sentence. In the settings window there must be no **DEV** label; that label means a debug build was used.

Notes:

- Release builds are the normal single instance. Debug builds (`.\scripts\build.ps1` without `-Release`) run as the separate dev instance, so don't share those.
- `.\scripts\build.ps1 -Release` builds only the exe, without the installer.
- Neither the exe nor the installer is code-signed yet, so Windows SmartScreen may warn on first run ("More info" → "Run anyway").

### In VS Code

Open the folder and install the recommended extensions when asked (rust-analyzer, Even Better TOML, CodeLLDB).
Then use **Terminal → Run Task…**:

- `me-voice: build (debug)` (also **Ctrl+Shift+B**)
- `me-voice: build (release)`
- `me-voice: build installer` (the release build plus the installer, see [Making a release](#making-a-release))
- `me-voice: test`
- `me-voice: run (debug)`
- `me-voice: open settings window`

If rust-analyzer reports errors in `whisper-rs-sys`, run the debug build task once and reload the window.

### Development instance

Debug builds (`.\scripts\build.ps1`) run as a separate **dev** instance, so you can test next to the installed app without the two getting in each other's way. The dev instance has its own settings, history, log and lock (folders ending in `-dev`), its own sockets, and shows **DEV** in the settings window. Models are shared, so nothing is downloaded twice.

- `me-voice.exe --dev` runs a release build as the dev instance.
- `ME_VOICE_DEV=0` runs a debug build as the normal instance; `ME_VOICE_DEV=1` forces dev.
- Give the dev instance a different shortcut (Shortcut page), or the two will compete for the same keys.

### Command-line options

```
me-voice                       start the tray app (a second start opens settings)
me-voice settings              open the settings window
me-voice toggle                start/stop dictation in the running app (for desktop shortcuts)
me-voice quit                  quit the running app (same as Quit in the tray menu)
me-voice microphones           list the available microphones
me-voice transcribe file.wav   transcribe a 16 kHz WAV and print the result and timing
me-voice live-test file.wav    play a 16 kHz WAV through the live preview and voice commands, printing each update
```

### macOS and Linux

Windows is the primary locally tested platform. macOS CI builds and smoke-tests the Apple silicon app; microphone permissions and real dictation still need testing on a Mac. Linux has not been tested end-to-end.

- **macOS**: install Xcode command-line tools, Rust, CMake and LLVM (`brew install cmake llvm`; optionally `librsvg` for the app icon), then run [`build-macos.sh`](scripts/build-macos.sh) on a Mac:
  ```bash
  ./scripts/build-macos.sh              # release build -> dist/me-voice.app
  ./scripts/build-macos.sh --dmg        # also installer/output/me-voice-<version>.dmg
  ./scripts/build-macos.sh --test       # unit tests
  ```
  Apple silicon only: Intel Macs aren't supported, because the ONNX Runtime crate has no prebuilt binary for them. The app is a menu-bar app (no Dock icon) with an ad-hoc signature, not a Developer ID one, so on first open use right-click → **Open**. Allow **Microphone** and **Accessibility** access when asked. The bundle metadata is in [`packaging/macos/Info.plist`](packaging/macos/Info.plist).
  - Move the app to **Applications** before enabling **Start at login**. This creates a per-user LaunchAgent in `~/Library/LaunchAgents`; it takes effect at the next sign-in. Disabling it removes the agent without stopping the current app.
  - Profile app names are executable names such as `Safari` or `Google Chrome`, not Windows `.exe` names. App detection also enables per-app dashboard statistics.
  - Settings, models and the log are under `~/Library/Application Support/me-voice`. Startup failures are written to `me-voice.log` there. Reopening after a quit or crash recovers stale IPC sockets automatically.
  - The macOS CI build also runs `bash scripts/smoke-macos.sh` to check packaged startup, normal quit and restart after a forced exit. Microphone permissions and real dictation still need testing on a Mac.
- **Linux**: install CMake, clang/libclang, and the ALSA, GTK and xdotool development packages.
  - X11 works.
  - On **Wayland**, global shortcuts are blocked. Bind a shortcut in your desktop settings to `me-voice toggle` instead.
- **WSL (Ubuntu)**: builds the Linux version, not the Mac one. The macOS app and `.dmg` need Apple's tools, so run `scripts/build-macos.sh` on a Mac (or a macOS CI runner). In WSL:
  ```bash
  sudo apt update
  sudo apt install -y build-essential cmake clang libclang-dev pkg-config libasound2-dev libgtk-3-dev libxdo-dev libxkbcommon-dev libwayland-dev libx11-dev libayatana-appindicator3-dev libssl-dev
  curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y && . "$HOME/.cargo/env"

  cd /path/to/repo   # adjust to where you cloned the repository
  export LIBCLANG_PATH=$(dirname "$(find /usr/lib -name 'libclang*.so*' | head -1)")
  export BINDGEN_EXTRA_CLANG_ARGS=""
  CARGO_TARGET_DIR=$HOME/me-voice-target cargo build --release   # -> ~/me-voice-target/release/me-voice
  ```
  If `apt` says a package has no installation candidate, run `sudo apt update` first. `CARGO_TARGET_DIR` keeps Linux files out of the Windows `target\` folder and is faster than building on `/mnt/c`. The tray icon and shortcut only work if WSL has a display (WSLg).
- On Linux, set `LIBCLANG_PATH` and `BINDGEN_EXTRA_CLANG_ARGS` in your environment (they override the Windows paths in `.cargo/config.toml`) and build with `cargo build --release`.

## Speed

Measured on an Intel Core Ultra 7 265H (CPU only), 20 seconds of speech:

| Model | Transcription | Memory |
|---|---|---|
| English 244 (default, most accurate) | 1.3 s | 252 MB |
| English 74 | 0.4 s | 78 MB |
| English 39 | 0.2 s | 42 MB |

The **live preview** (the words in the card while you talk) uses the small English 39 model by default, so it updates about three times a second at 30-90 ms per update, while the pasted text still comes from the main model. Change both on the **Speech** page. Models load on first use and are unloaded after the idle time set under **Behaviour**; while idle the app uses about 3 MB and no CPU.

## Models and languages

The available models are listed in [`models.json`](models.json). The default is **English 244** (`futo-en-244`).

**To switch model or language:** open Settings → **Speech**, click a model card (**Download** first if it isn't ready), choose the language (**Auto**, **English**, **Nederlands**, or more under *More languages*), and **Save**.

There are three engines:

- **Whisper** (whisper.cpp): English and multilingual models. English-only models always transcribe as English.
- **Parakeet TDT 0.6B v3** (NVIDIA, int8 ONNX): 25 European languages with automatic language detection. Choose **Auto** to let it detect the language. It is a folder of four files (about 640 MB), downloaded together.
- **FUTO ASR4ALL** (ONNX, medium and large): small English-only models with their own punctuation and capitals. They run on the CPU and don't use the dictionary words as a hint; replacements and snippets still work. On 73 LibriSpeech clips 5.9% (medium) and 4.4% (large) of the words were wrong.

**To add a model:** copy `models.json` to the settings folder and add an entry:

```json
{
  "id": "my-model",
  "name": "My model",
  "url": "https://example.com/model.bin",
  "file": "my-model.bin",
  "sha256": null,
  "languages": ["en"],
  "acft": false
}
```

- The model must be a whisper.cpp (GGML) `.bin` file, unless `"engine"` is `"parakeet"` or `"asr4all"`. Those models are a folder: list its files in `"files"` (each with `url`, `file` and `sha256`) instead of `url`.
- `"sizeMb"` is the approximate download size shown on the Speech page.
- Set `"acft": true` only for ACFT-finetuned models. Those can skip Whisper's 30-second padding, which makes short dictations much faster.
- `sha256` is checked after download when it's set.

Models are stored in `%LOCALAPPDATA%\me-voice\data\models` on Windows.

## Project layout

```
models.json          built-in model list
scripts/
  build.ps1          Windows build script
  build-macos.sh     macOS build script
  release.ps1        version bump and changelog
installer/           Inno Setup script (Windows)
packaging/           macOS app bundle files
plan/                design explorations and research
src/
  main.rs            command-line entry point
  settings.rs        settings.json
  app/               the tray app
    mod.rs           event loop: shortcut → record → transcribe → paste
    dictation.rs     transcribing a recording, AI polish
    tray.rs          tray icon and menu
    ipc.rs           messages between app, settings window and `toggle`
    instance.rs      single-instance lock
    power.rs         process priority, power throttling
    log.rs           log file
    update.rs        updates from GitHub releases
  speech/            sound in, text out
    audio.rs         microphone capture (open only while recording)
    weak_mic.rs      finds the pauses in noisy sound (Lab)
    transcriber.rs   whisper.cpp wrapper, audio_ctx, idle unload
    asr4all.rs       FUTO ASR4ALL models (ONNX)
    models.rs        model list, download, checksum
    sound.rs         start/stop beeps
  text/              what happens to the text
    cleanup.rs       dictionary, snippets, filler words, spoken formatting
    polish.rs        AI clean-up
    context.rs       screen and clipboard context for the AI
    insert.rs        paste via clipboard (restores it) or type out
    foreground.rs    the app in front
    history.rs       dictation history and dashboard numbers
    profiles.rs      per-app profiles
  ui/                windows
    settings/        settings window (egui), one file per page
    theme.rs         look of the settings window: fonts, colours, cards, icons
    pages.rs         Dashboard and History pages
    overlay.rs       the listening pill at the top of the screen
    paragraph_window.rs  the "Dictate paragraph" window (own process: me-voice paragraph)
    fix_window.rs    the "Fix last dictation" window
    text_menu.rs     right-click menu for text fields
    window_state.rs  remembered window positions
    icon.rs          app icon
```

## Licences

- The app source is licensed under [MIT](LICENSE). Dependencies and model files have their own licenses and terms.
- The ASR4ALL models are downloaded unchanged from FUTO, under the [FUTO Model Weights License](https://huggingface.co/futo-org/asr4all-m/blob/main/LICENSE). Dictation and commercial use are allowed; surveillance, profiling and the other uses it lists are not. A copy is saved next to the model.
- The Whisper models are OpenAI Whisper finetuned by FUTO. OpenAI's Whisper weights are MIT, and FUTO's whisper-acft code is MIT. The model files themselves don't state a licence, so check with FUTO before redistributing them.
