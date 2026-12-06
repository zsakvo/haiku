import { common, wantAgent, WantAgent } from "@kit.AbilityKit";
import { window } from "@kit.ArkUI";
import { backgroundTaskManager } from "@kit.BackgroundTasksKit";
import { BusinessError, commonEventManager, deviceInfo } from "@kit.BasicServicesKit";
import {
  NshSpeechCreateParams,
  NshSpeechEngine,
  NshSpeechProvider,
  NshSpeechProviderError,
} from "@nsh/harmonyos";

const BG_AUDIO_START_EVENT = "cc.zsakvo.haiku.event.BG_AUDIO_START";
const BG_AUDIO_STOP_EVENT = "cc.zsakvo.haiku.event.BG_AUDIO_STOP";

function isDesktopDevice(): boolean {
  const kind = (deviceInfo.deviceType ?? "").trim();
  return kind === "2in1" || kind === "pc" || kind === "desktop";
}

function enableImmersiveLayout(ctx: common.UIAbilityContext): void {
  if (isDesktopDevice()) {
    return;
  }
  window
    .getLastWindow(ctx)
    .then((win: window.Window): Promise<void> => win.setWindowLayoutFullScreen(true))
    .catch((): void => {});
}

class BackgroundAudioKeeper {
  private readonly ctx: common.UIAbilityContext;
  private subscriber?: commonEventManager.CommonEventSubscriber;
  private cachedAgent?: WantAgent;
  private desired: boolean = false;
  private active: boolean = false;
  private syncing: boolean = false;

  constructor(ctx: common.UIAbilityContext) {
    this.ctx = ctx;
  }

  install(): void {
    try {
      backgroundTaskManager.on("continuousTaskCancel", (): void => {
        this.active = false;
        console.info("[Haiku] background audio task canceled by system");
      });
    } catch {
      // API < 15 does not provide continuousTaskCancel; task transitions still work.
    }

    const subscribeInfo: commonEventManager.CommonEventSubscribeInfo = {
      events: [BG_AUDIO_START_EVENT, BG_AUDIO_STOP_EVENT],
      publisherBundleName: this.ctx.abilityInfo.bundleName,
    };
    try {
      const subscriber = commonEventManager.createSubscriberSync(subscribeInfo);
      this.subscriber = subscriber;
      commonEventManager.subscribe(
        subscriber,
        (err: BusinessError, data: commonEventManager.CommonEventData): void => {
          if (err) {
            console.warn(`[Haiku] background audio event error: ${err.code} ${err.message}`);
            return;
          }
          if (data.event === BG_AUDIO_START_EVENT) {
            this.setDesired(true);
          } else if (data.event === BG_AUDIO_STOP_EVENT) {
            this.setDesired(false);
          }
        },
      );
    } catch (error) {
      console.warn(`[Haiku] background audio subscriber failed: ${String(error)}`);
    }
  }

  private setDesired(next: boolean): void {
    this.desired = next;
    if (!this.syncing) {
      void this.sync();
    }
  }

  private async getLaunchAgent(): Promise<WantAgent> {
    if (this.cachedAgent !== undefined) {
      return this.cachedAgent;
    }
    const info: wantAgent.WantAgentInfo = {
      wants: [
        {
          bundleName: this.ctx.abilityInfo.bundleName,
          abilityName: this.ctx.abilityInfo.name,
        },
      ],
      actionType: wantAgent.OperationType.START_ABILITY,
      requestCode: 0,
      actionFlags: [wantAgent.WantAgentFlags.UPDATE_PRESENT_FLAG],
    };
    const agent = await wantAgent.getWantAgent(info);
    this.cachedAgent = agent;
    return agent;
  }

  private async sync(): Promise<void> {
    this.syncing = true;
    try {
      while (this.active !== this.desired) {
        if (this.desired) {
          try {
            const agent = await this.getLaunchAgent();
            await backgroundTaskManager.startBackgroundRunning(
              this.ctx,
              backgroundTaskManager.BackgroundMode.AUDIO_PLAYBACK,
              agent,
            );
            this.active = true;
            console.info("[Haiku] background audio task started");
          } catch (error) {
            const err = error as BusinessError;
            console.warn(
              `[Haiku] startBackgroundRunning failed: ${err?.code ?? "unknown"} ${err?.message ?? String(error)}`,
            );
            break;
          }
        } else {
          try {
            await backgroundTaskManager.stopBackgroundRunning(this.ctx);
            console.info("[Haiku] background audio task stopped");
          } catch (error) {
            const err = error as BusinessError;
            console.warn(
              `[Haiku] stopBackgroundRunning failed: ${err?.code ?? "unknown"} ${err?.message ?? String(error)}`,
            );
          }
          this.active = false;
        }
      }
    } finally {
      this.syncing = false;
    }
  }
}

let keeper: BackgroundAudioKeeper | undefined = undefined;

function installHostBridge(): void {
  const ctx = getContext() as common.UIAbilityContext | undefined;
  if (ctx === undefined) {
    return;
  }
  enableImmersiveLayout(ctx);
  if (keeper === undefined) {
    keeper = new BackgroundAudioKeeper(ctx);
    keeper.install();
  }
}

class HaikuHostProvider implements NshSpeechProvider {
  // HostSession calls isAvailable() on the UI thread while binding the main
  // window, which lets Haiku wire edge-to-edge layout and continuous background
  // audio tasks without modifying nsh-platform-harmonyos's generated EntryAbility.
  isAvailable(): boolean {
    installHostBridge();
    return false;
  }

  async createEngine(_params: NshSpeechCreateParams): Promise<NshSpeechEngine> {
    throw new NshSpeechProviderError(1002200008, "speechRecognizer is disabled");
  }
}

const provider: NshSpeechProvider = new HaikuHostProvider();
export default provider;
