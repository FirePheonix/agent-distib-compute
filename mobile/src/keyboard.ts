// Room for the on-screen keyboard. Android draws the app behind it (edge to
// edge) and no longer shrinks the window, so whatever sits at the bottom of a
// screen has to move up by itself, or you type into a field you can't see.
import { useEffect, useState } from "react";
import { Keyboard } from "react-native";

/** The keyboard's height above the navigation bar; 0 while it is closed. */
export function useKeyboardHeight(): number {
  const [height, setHeight] = useState(() => Keyboard.metrics?.()?.height ?? 0);
  useEffect(() => {
    const up = Keyboard.addListener("keyboardDidShow", (e) => setHeight(Math.max(0, e.endCoordinates.height)));
    const down = Keyboard.addListener("keyboardDidHide", () => setHeight(0));
    return () => { up.remove(); down.remove(); };
  }, []);
  return height;
}
