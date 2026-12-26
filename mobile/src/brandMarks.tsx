// The agents' and Ubuntu's own logos, drawn on a 24 x 24 square. Agents:
// @lobehub/icons-static-svg (MIT), as on the desktop and the website. Ubuntu:
// simple-icons (CC0). The marks are their owners' trademarks, used only to
// name what runs.
import { Defs, G, LinearGradient, Path, Stop } from "react-native-svg";

export type Brand = "claude" | "codex" | "gemini" | "opencode" | "ubuntu";

const CLAUDE = "M20.998 10.949H24v3.102h-3v3.028h-1.487V20H18v-2.921h-1.487V20H15v-2.921H9V20H7.488v-2.921H6V20H4.487v-2.921H3V14.05H0V10.95h3V5h17.998v5.949zM6 10.949h1.488V8.102H6v2.847zm10.51 0H18V8.102h-1.49v2.847z";
const CODEX = "M9.064 3.344a4.578 4.578 0 012.285-.312c1 .115 1.891.54 2.673 1.275.01.01.024.017.037.021a.09.09 0 00.043 0 4.55 4.55 0 013.046.275l.047.022.116.057a4.581 4.581 0 012.188 2.399c.209.51.313 1.041.315 1.595a4.24 4.24 0 01-.134 1.223.123.123 0 00.03.115c.594.607.988 1.33 1.183 2.17.289 1.425-.007 2.71-.887 3.854l-.136.166a4.548 4.548 0 01-2.201 1.388.123.123 0 00-.081.076c-.191.551-.383 1.023-.74 1.494-.9 1.187-2.222 1.846-3.711 1.838-1.187-.006-2.239-.44-3.157-1.302a.107.107 0 00-.105-.024c-.388.125-.78.143-1.204.138a4.441 4.441 0 01-1.945-.466 4.544 4.544 0 01-1.61-1.335c-.152-.202-.303-.392-.414-.617a5.81 5.81 0 01-.37-.961 4.582 4.582 0 01-.014-2.298.124.124 0 00.006-.056.085.085 0 00-.027-.048 4.467 4.467 0 01-1.034-1.651 3.896 3.896 0 01-.251-1.192 5.189 5.189 0 01.141-1.6c.337-1.112.982-1.985 1.933-2.618.212-.141.413-.251.601-.33.215-.089.43-.164.646-.227a.098.098 0 00.065-.066 4.51 4.51 0 01.829-1.615 4.535 4.535 0 011.837-1.388zm3.482 10.565a.637.637 0 000 1.272h3.636a.637.637 0 100-1.272h-3.636zM8.462 9.23a.637.637 0 00-1.106.631l1.272 2.224-1.266 2.136a.636.636 0 101.095.649l1.454-2.455a.636.636 0 00.005-.64L8.462 9.23z";
const GEMINI = "M20.616 10.835a14.147 14.147 0 01-4.45-3.001 14.111 14.111 0 01-3.678-6.452.503.503 0 00-.975 0 14.134 14.134 0 01-3.679 6.452 14.155 14.155 0 01-4.45 3.001c-.65.28-1.318.505-2.002.678a.502.502 0 000 .975c.684.172 1.35.397 2.002.677a14.147 14.147 0 014.45 3.001 14.112 14.112 0 013.679 6.453.502.502 0 00.975 0c.172-.685.397-1.351.677-2.003a14.145 14.145 0 013.001-4.45 14.113 14.113 0 016.453-3.678.503.503 0 000-.975 13.245 13.245 0 01-2.003-.678z";
const OPENCODE = "M16 6H8v12h8V6zm4 16H4V2h16v20z";
const UBUNTU = "M17.61.455a3.41 3.41 0 0 0-3.41 3.41 3.41 3.41 0 0 0 3.41 3.41 3.41 3.41 0 0 0 3.41-3.41 3.41 3.41 0 0 0-3.41-3.41zM12.92.8C8.923.777 5.137 2.941 3.148 6.451a4.5 4.5 0 0 1 .26-.007 4.92 4.92 0 0 1 2.585.737A8.316 8.316 0 0 1 12.688 3.6 4.944 4.944 0 0 1 13.723.834 11.008 11.008 0 0 0 12.92.8zm9.226 4.994a4.915 4.915 0 0 1-1.918 2.246 8.36 8.36 0 0 1-.273 8.303 4.89 4.89 0 0 1 1.632 2.54 11.156 11.156 0 0 0 .559-13.089zM3.41 7.932A3.41 3.41 0 0 0 0 11.342a3.41 3.41 0 0 0 3.41 3.409 3.41 3.41 0 0 0 3.41-3.41 3.41 3.41 0 0 0-3.41-3.41zm2.027 7.866a4.908 4.908 0 0 1-2.915.358 11.1 11.1 0 0 0 7.991 6.698 11.234 11.234 0 0 0 2.422.249 4.879 4.879 0 0 1-.999-2.85 8.484 8.484 0 0 1-.836-.136 8.304 8.304 0 0 1-5.663-4.32zm11.405.928a3.41 3.41 0 0 0-3.41 3.41 3.41 3.41 0 0 0 3.41 3.41 3.41 3.41 0 0 0 3.41-3.41 3.41 3.41 0 0 0-3.41-3.41z";

export const isBrand = (kind: string | null | undefined): kind is Brand => !!kind && ["claude", "codex", "gemini", "opencode", "ubuntu"].includes(kind);

/** The chip a logo sits on, where it has a colour of its own. */
export const BRAND_TILE: Partial<Record<Brand, string>> = { codex: "#ffffff", ubuntu: "#E95420" };

/** The logo itself, for inside an <Svg>. `ink` colours OpenCode's, which has no colour of its own. */
export function BrandArt({ kind, ink }: { kind: Brand; ink: string }) {
  switch (kind) {
    case "claude":
      return <Path d={CLAUDE} fill="#D97757" fillRule="evenodd" clipRule="evenodd" />;
    case "codex":
      return (
        <G>
          <Defs>
            <LinearGradient id="codex" gradientUnits="userSpaceOnUse" x1="12" x2="12" y1="3" y2="21">
              <Stop offset="0" stopColor="#B1A7FF" /><Stop offset="0.5" stopColor="#7A9DFF" /><Stop offset="1" stopColor="#3941FF" />
            </LinearGradient>
          </Defs>
          <Path d={CODEX} fill="url(#codex)" />
        </G>
      );
    case "gemini":
      return (
        <G>
          <Defs>
            <LinearGradient id="gemini-g" gradientUnits="userSpaceOnUse" x1="7" x2="11" y1="15.5" y2="12"><Stop offset="0" stopColor="#08B962" /><Stop offset="1" stopColor="#08B962" stopOpacity="0" /></LinearGradient>
            <LinearGradient id="gemini-r" gradientUnits="userSpaceOnUse" x1="8" x2="11.5" y1="5.5" y2="11"><Stop offset="0" stopColor="#F94543" /><Stop offset="1" stopColor="#F94543" stopOpacity="0" /></LinearGradient>
            <LinearGradient id="gemini-y" gradientUnits="userSpaceOnUse" x1="3.5" x2="17.5" y1="13.5" y2="12"><Stop offset="0" stopColor="#FABC12" /><Stop offset="0.46" stopColor="#FABC12" stopOpacity="0" /></LinearGradient>
          </Defs>
          {["#3186FF", "url(#gemini-g)", "url(#gemini-r)", "url(#gemini-y)"].map((fill) => <Path key={fill} d={GEMINI} fill={fill} />)}
        </G>
      );
    case "opencode":
      return <Path d={OPENCODE} fill={ink} fillRule="evenodd" />;
    case "ubuntu":
      return <Path d={UBUNTU} fill="#ffffff" />;
  }
}
