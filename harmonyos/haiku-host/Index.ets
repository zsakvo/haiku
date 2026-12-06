import { common } from "@kit.AbilityKit";
import { window } from "@kit.ArkUI";
import { deviceInfo } from "@kit.BasicServicesKit";
import {
  NshSpeechCreateParams,
  NshSpeechEngine,
  NshSpeechProvider,
  NshSpeechProviderError,
} from "@nsh/harmonyos";

function isDesktopDevice(): boolean {
  const kind = (deviceInfo.deviceType ?? "").trim();
  return kind === "2in1" || kind === "pc" || kind === "desktop";
}

function enableImmersiveLayout(): void {
  if (isDesktopDevice()) {
    return;
  }
  const ctx = getContext() as common.UIAbilityContext | undefined;
  if (ctx === undefined) {
    return;
  }
  window
    .getLastWindow(ctx)
    .then((win: window.Window): Promise<void> => win.setWindowLayoutFullScreen(true))
    .catch((): void => {});
}

class ImmersiveHostProvider implements NshSpeechProvider {
  // HostSession calls isAvailable() on the UI thread while binding the main
  // window, which lets Haiku enable edge-to-edge layout without modifying
  // nsh-platform-harmonyos's generated EntryAbility template.
  isAvailable(): boolean {
    enableImmersiveLayout();
    return false;
  }

  async createEngine(_params: NshSpeechCreateParams): Promise<NshSpeechEngine> {
    throw new NshSpeechProviderError(1002200008, "speechRecognizer is disabled");
  }
}

const provider: NshSpeechProvider = new ImmersiveHostProvider();
export default provider;
