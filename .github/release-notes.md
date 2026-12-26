Mitochondria turns your laptops, desktops and Android phone into one network for coding agents and commands. Each job runs on whichever device has the most room.

## New in this release

- **Schedule tasks from the app.** Run a command or a coding agent later, once or on a repeat (every day, weekdays, every week, every few hours). On the phone it's **When** in a new job, with the list under Jobs → **Scheduled**. On the computer it's **New schedule** on the Schedules page.
- **The phone's work comes back as a diff.** Agents in the phone's Linux box can now return their file changes for review, like agents on computers.
- **Agents pick how to answer.** Asked to change something, an agent edits the files and they come back as one diff. Asked a question or for a review, it changes nothing and answers in its message.
- **A computer in use takes jobs again.** A laptop with less than about 2 GB free was treated as having no room at all, so jobs and scheduled runs waited in the queue.
- **Real logos in the phone app** for Claude Code, Codex, Gemini, OpenCode and Ubuntu.

Update the app on the phone and on your computers to get all of these.

Licensed under Apache-2.0.

## Which file do I need?

| Device | Download |
|---|---|
| **Windows**: desktop app | `Mitochondria-*-win-x64.exe` |
| **macOS** (Apple Silicon): desktop app | `Mitochondria-*-mac-arm64.dmg` |
| **Linux**: desktop app | `Mitochondria-*-linux-x86_64.AppImage` or `Mitochondria-*-linux-amd64.deb` |
| **Android phone**: Mitochondria app (control + share this phone) | `mito-android.apk` |
| Android phone with Termux instead | `mito-android-arm64.tar.gz` |
| Command line: coordinator, worker and `mito` CLI | `mito-windows-x86_64.zip`, `mito-linux-x86_64.tar.gz`, `mito-macos-arm64.tar.gz` |

## Getting started

1. Install the desktop app on the computer that is on the most, and choose **Start a network here**.
2. On every other laptop, install the app and choose **Join a network**. The first computer shows a code under **Add a device**.
3. For an Android phone, install `mito-android.apk` (allow installing from your browser when asked), and follow it: it asks for the address and **Mitochondria app** code from **Add a device**, then sets the phone up.

The installers aren't code-signed yet. On Windows, click **More info → Run anyway**. On macOS, right-click the app and choose **Open**, or run `xattr -dr com.apple.quarantine /Applications/Mitochondria.app`.

More detail: [docs/testing-two-devices.md](https://github.com/FirePheonix/Mitochondria/blob/main/docs/testing-two-devices.md).
