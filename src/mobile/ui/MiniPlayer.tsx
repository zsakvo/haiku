import { createMotion, List, Text, token, View, type AnimatedNode } from "nsh";
import { Button } from "nsh/base";
import { ListMessage, Sheet } from "./kit";
import { ProgressRing } from "haiku/native";
import { artistCredit } from "../../state/home";
import type { MobilePlayback } from "../playback";
import { focus } from "../../ui/Button";
import { Icon } from "../../ui/Icon";
import { glassSurface } from "./glassSurface";
import { ShelfCover } from "./ShelfCover";
import { TrackRow } from "./TrackRow";

const control = `relative size-(--mobile-mini-control-size) shrink-0 rounded-full items-center justify-center active:opacity-75 ${focus}`;
const hitInset = () => (token("mobile-touch-target") - token("mobile-mini-control-size")) / 2;

/** Native looping spinner shared by the two transports. */
export function BufferingIcon(props: { large?: boolean; tint?: string }) {
  const spin = createMotion({ enter: "spin" });
  return <View style={spin.style}><Icon name="sync" class={props.large ? "size-(--mobile-player-play-icon)" : "size-(--mobile-mini-icon-size)"}
    tint={props.tint ?? token(props.large ? "mobile-player-shade-bottom" : "foreground")} /></View>;
}

/** The artwork and text open the full player independently of the three controls. */
export function MiniPlayer(props: { player: MobilePlayback; lift?: AnimatedNode; hidden?: boolean; onOpen: () => void }) {
  const { current, playing, buffering, core, command, queueOpen } = props.player;
  return <If when={!!current()}>
    <View class="absolute left-(--mobile-page-inset) right-(--mobile-page-inset) h-(--mobile-mini-height) rounded-full flex-row items-center pl-(--mobile-mini-inset-left) pr-(--mobile-mini-inset-right) gap-(--mobile-card-gap)"
      accessibilityElementsHidden={!!props.hidden}
      style={{
        ...glassSurface(),
        bottom: 10,
        marginBottom: "env(safe-area-inset-bottom)",
        visibility: props.hidden ? "hidden" : "visible",
        pointerEvents: props.hidden ? "none" : "auto",
        ...(props.lift ? { transform: [{ translateY: props.lift }] } : undefined),
      }}>
      <Button accessibilityLabel="打开正在播放" onPress={props.onOpen}
        class={`flex-1 min-w-0 min-h-(--mobile-touch-target) flex-row items-center gap-(--mobile-card-gap) active:opacity-75 ${focus}`}>
      <ShelfCover src={current()?.cover} class="size-(--mobile-mini-cover-size) rounded-full" />
      <View class="flex-1 min-w-0 gap-(--mobile-track-text-gap)">
        <Text class="font-medium text-foreground" style={{ fontSize: token("mobile-track-title-size"), numberOfLines: 1, textOverflow: "ellipsis" }}>{current()?.title}</Text>
        <Text class="text-muted-foreground" style={{ fontSize: token("mobile-shelf-caption-size"), numberOfLines: 1, textOverflow: "ellipsis" }}>{artistCredit(current()!.artists)}</Text>
      </View>
      </Button>
      <View class="flex-row items-center gap-(--mobile-mini-control-gap)">
        <Button class={control} hitSlop={hitInset()} accessibilityLabel={playing() || buffering() ? "暂停" : "播放"}
          onPress={() => void command(core.player.toggle())}>
          <View class="absolute size-(--mobile-mini-ring) pointer-events-none"><ProgressRing active={!props.hidden} diameter={token("mobile-mini-ring")}
            lineWidth={token("mobile-mini-ring-width")} trackColor={token("border")} progressColor={props.player.accent()?.primary ?? token("primary")} /></View>
          <If when={buffering()}><BufferingIcon /></If>
          <If when={!buffering()}><Icon name={playing() ? "pause" : "play"} class="size-(--mobile-mini-icon-size)" /></If>
        </Button>
        <Button class={control} hitSlop={hitInset()} accessibilityLabel="下一首" onPress={() => void command(core.player.next())}>
          <Icon name="skipNext" class="size-(--mobile-mini-icon-size)" />
        </Button>
        <Button class={control} hitSlop={hitInset()} accessibilityLabel="播放队列" onPress={() => queueOpen.set(true)}>
          <Icon name="playlist" class="size-(--mobile-mini-icon-size)" />
        </Button>
      </View>
    </View>
  </If>;
}

/** Both queue buttons open this one sheet above the current transport. */
export function PlaybackQueue(props: { player: MobilePlayback }) {
  const { core, queue, index, queueOpen: open, command } = props.player;
  return <Sheet list bleed title={`播放队列 · ${queue().length} 首`} open={open()} close={() => open.set(false)}
    trailing={<Button class="size-11 items-center justify-center active:opacity-60" accessibilityLabel="关闭队列" onPress={() => open.set(false)}>
      <Icon name="close" class="size-5" /></Button>}>
    <If when={!queue().length}><ListMessage title="播放队列为空" /></If>
    <List class="flex-1" each={queue()} estimatedItemSize={token("mobile-track-height")} initialScrollIndex={Math.max(0, index())}>
      {(track, i) => <View class="mx-2 px-3 rounded-xl" style={{ backgroundColor: index() === i() ? props.player.accent()?.soft ?? token("selection") : undefined }}><TrackRow accent={props.player.accent() ?? undefined} track={track()} playing={index() === i()} trailing={index() === i() ? "playing" : undefined} onPlay={() => void command(core.player.jump(i()))} /></View>}
    </List>
  </Sheet>;
}
