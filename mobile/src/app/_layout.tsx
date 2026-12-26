import { Stack } from "expo-router";
import { StatusBar } from "expo-status-bar";
import { SafeAreaProvider } from "react-native-safe-area-context";
import { PrefsProvider } from "../prefs";
import { SetupProvider } from "../setup";
import { MitoProvider } from "../store";
import { useDark, useTheme } from "../theme";

function Navigator() {
  const t = useTheme();
  const dark = useDark();
  return (
    <>
    <StatusBar style={dark ? "light" : "dark"} />
    <Stack
      screenOptions={{
        headerStyle: { backgroundColor: t.bg },
        headerTintColor: t.text,
        headerTitleStyle: { fontWeight: "600" },
        headerShadowVisible: false,
        contentStyle: { backgroundColor: t.bg },
      }}
    >
      <Stack.Screen name="(tabs)" options={{ headerShown: false, animation: "fade" }} />
      <Stack.Screen name="welcome" options={{ title: "Welcome", headerShown: false, animation: "fade" }} />
      <Stack.Screen name="pair" options={{ title: "Connect", headerShown: false }} />
      <Stack.Screen name="job/[id]" options={{ title: "Job" }} />
      <Stack.Screen name="thread/[id]" options={{ title: "Thread" }} />
      <Stack.Screen name="device/[id]" options={{ title: "Device" }} />
      <Stack.Screen name="terminal/new" options={{ title: "New terminal", presentation: "modal" }} />
      <Stack.Screen name="new" options={{ title: "New job", presentation: "modal" }} />
      <Stack.Screen name="workspaces" options={{ title: "Workspaces" }} />
      <Stack.Screen name="schedules" options={{ title: "Scheduled" }} />
      <Stack.Screen name="settings" options={{ title: "Settings" }} />
      <Stack.Screen name="how" options={{ title: "How it works" }} />
      <Stack.Screen name="signin/[id]" options={{ title: "Sign in", presentation: "modal" }} />
    </Stack>
    </>
  );
}

export default function RootLayout() {
  return (
    <SafeAreaProvider>
      <PrefsProvider>
        <MitoProvider>
          <SetupProvider>
            <Navigator />
          </SetupProvider>
        </MitoProvider>
      </PrefsProvider>
    </SafeAreaProvider>
  );
}
