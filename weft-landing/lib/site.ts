export const REPO = "https://github.com/FirePheonix/Mitochondria";
export const RELEASES = `${REPO}/releases/latest`;
export const DL = `${RELEASES}/download`;
export const VERSION: string = "0.1.13";
/* v0.1.4 went out under the old name, Weft. Releases after it are named
   Mitochondria-<version>-* (apps) and mito-* (command line), so bumping
   VERSION past 0.1.4 switches the links over on its own. */
const APP = VERSION === "0.1.4" ? "Weft" : "Mitochondria";
const CLI = VERSION === "0.1.4" ? "weft" : "mito";

export type OsKey = "windows" | "mac" | "linux" | "android";

export const DOWNLOADS: Record<
  OsKey,
  { label: string; file: string; href: string; note: string; cli?: { file: string; href: string } }
> = {
  windows: {
    label: "Windows",
    file: `${APP}-${VERSION}-win-x64.exe`,
    href: `${DL}/${APP}-${VERSION}-win-x64.exe`,
    note: "Installer · Windows 10 and 11",
    cli: { file: `${CLI}-windows-x86_64.zip`, href: `${DL}/${CLI}-windows-x86_64.zip` },
  },
  mac: {
    label: "macOS",
    file: `${APP}-${VERSION}-mac-arm64.dmg`,
    href: `${DL}/${APP}-${VERSION}-mac-arm64.dmg`,
    note: "Apple Silicon",
    cli: { file: `${CLI}-macos-arm64.tar.gz`, href: `${DL}/${CLI}-macos-arm64.tar.gz` },
  },
  linux: {
    label: "Linux",
    file: `${APP}-${VERSION}-linux-x86_64.AppImage`,
    href: `${DL}/${APP}-${VERSION}-linux-x86_64.AppImage`,
    note: "AppImage and .deb · x86_64",
    cli: { file: `${CLI}-linux-x86_64.tar.gz`, href: `${DL}/${CLI}-linux-x86_64.tar.gz` },
  },
  android: {
    label: "Android",
    file: `${CLI}-android.apk`,
    href: `${DL}/${CLI}-android.apk`,
    note: "App, or the Termux worker",
    cli: { file: `${CLI}-android-arm64.tar.gz`, href: `${DL}/${CLI}-android-arm64.tar.gz` },
  },
};

/** Downloads beyond the three desktop systems, behind the hero's "+n". */
export const MORE_DOWNLOADS: { key: string; os: OsKey; label: string; note: string; href: string }[] = [
  { key: "deb", os: "linux", label: "Debian / Ubuntu", note: ".deb", href: `${DL}/${APP}-${VERSION}-linux-amd64.deb` },
  { key: "appimage", os: "linux", label: "Any distro", note: "AppImage", href: DOWNLOADS.linux.href },
  { key: "android", os: "android", label: "Android", note: "APK", href: DOWNLOADS.android.href },
];
