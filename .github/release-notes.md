Mitochondria turns your laptops, desktops and Android phone into one network for coding agents and commands. Each job runs on whichever device has the most room.

## New in this release

- **Workspaces.** Pick a folder on your main computer, with one project or several, and every device can work on it. Each device keeps its own copy and only downloads what changed, uncommitted work included. No GitHub needed, and no starting from an empty folder.
- **Changes come back to the workspace.** What an agent changes on any device waits there as a diff. Apply it from the computer or the phone: changes from several devices are merged, and if the same lines changed, nothing is touched and it says so.
- **`MITO.md`** at the top of the folder makes it a workspace and holds your notes; every agent reads it first.
- **The phone shows diffs**, with a button to apply them.
- Claude Code and other agents started inside a workspace send their helpers into it by themselves.

Make one under **Workspaces** in the desktop app, or with `mito workspace init`. Update the app on the phone and on your computers first: older ones can't take jobs in a workspace.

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
