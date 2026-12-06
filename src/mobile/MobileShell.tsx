import { createSettings } from "../state/settings";
import { backupSettings } from "../state/backupSettings";
import { MePage } from "./pages/MePage";
import { createHomeScroll, homeHeaderHeight } from "./ui/homeScroll";
import { LIQUID_DOCK_BOTTOM_GAP, LIQUID_DOCK_HEIGHT, LIQUID_DOCK_LIFT, LIQUID_DOCK_MINI_GAP, LiquidTabBar, type LiquidTabItem } from "./ui/LiquidTabBar";
import { NavBar, navBarHeight, ScrollBackplate } from "./ui/kit";
import { SettingsScreen } from "./pages/settings";
import type { SettingsContext } from "./pages/settings/context";
import { cleanup, colorScheme, computed, createAnimatedValue, effect, Image, nativeComponent, platform, reduceMotion, safeArea, token, Scroll, signal, Text, View, windowSize, type AnimatedNode, type PanEvent } from "nsh";
import { hexToOklch } from "../ui/theme/palette";
import { Button, createNavStack, NavPage, NavStack, type StatusBar } from "nsh/base";
import { BackHandler, Haptics } from "nsh/mobile";
import { createPlugins } from "../state/plugins";
import { createAppearance } from "../ui/theme";
import { PlaylistsPage } from "./pages/PlaylistsPage";
import { SearchPage } from "./pages/SearchPage";
import { DiscoverPage } from "./pages/DiscoverPage";
import { MiniPlayer, PlaybackQueue } from "./ui/MiniPlayer";
import { NowPlayingPage } from "./pages/NowPlayingPage";
import { createMobilePlayback } from "./playback";
import type { Core } from "haiku/native";
import { ToastOutlet } from "../ui/Toaster";
import { SourceDetailPage } from "./pages/SourceDetailPage";
import { detailRoute, type MobileRoute } from "./tabs";
import { focus } from "../ui/Button";
import { Icon } from "../ui/Icon";
import { useSource } from "../state/home";
import type { PluginSnapshot } from "../state/plugins";
import { errorMessage, toast } from "../state/toasts";
import { SourcePicker } from "./ui/SourcePicker";
import { CategoriesPage, CategoryPage } from "./pages/CategoriesPage";
import { AudiobooksPage } from "./pages/AudiobooksPage";
import { FavoritesPage, LocalDetailPage } from "./pages/FavoritesPage";

const androidNative = platform.os === "android" && platform.name !== "harmonyos";
const AwakeView = nativeComponent("haiku.AwakeView", { props: [] });
const HighRefreshView = nativeComponent("haiku.HighRefreshView", { props: [] });

function MobileTransport(props: {
  core: Core; queueOpen: import("nsh").Signal<boolean>; hideBar: boolean; keepAwake: boolean;
  miniLift: AnimatedNode; expanded: boolean; setExpanded: (value: boolean) => void;
  setCovered: (value: boolean) => void; setVisible: (value: boolean) => void;
}) {
  const player = createMobilePlayback(props.core, props.queueOpen);
  const everOpened = signal(false);
  effect(() => {
    const visible = !!player.current();
    props.setVisible(visible);
    if (!visible) {
      everOpened.set(false);
      props.setCovered(false);
      props.setExpanded(false);
    } else if (props.expanded) {
      everOpened.set(true);
    }
  });
  return <>
    <If when={androidNative && props.keepAwake && player.playing()}><AwakeView class="absolute size-px pointer-events-none" /></If>
    <MiniPlayer player={player} lift={props.miniLift} hidden={props.hideBar || props.expanded} onOpen={() => props.setExpanded(true)} />
    <If when={everOpened() && !!player.current()}>
      <NowPlayingPage open={props.expanded} player={player} onClose={() => props.setExpanded(false)} onCoveredChange={props.setCovered} />
    </If>
    <PlaybackQueue player={player} />
  </>;
}

function PlaceholderPage(p: { title: string; message: string; bottom: number; cover?: string; back?: () => void; statusBar: StatusBar }) {
  const scroll = createAnimatedValue(0);
  return <NavPage title={p.title} statusBar={p.statusBar} headerVisible={false}><View class="flex-1 bg-background">
    <Scroll class="flex-1" scrollValue={scroll} contentClass="px-(--mobile-page-inset) gap-(--mobile-card-gap)"
      contentStyle={{ paddingTop: navBarHeight() + 16, paddingBottom: p.bottom }}>
      <If when={!!p.cover}><Image src={p.cover!} class="w-full aspect-square rounded-(--radius-panel)" style={{ objectFit: "cover" }} /></If>
      <Text class="text-muted-foreground">{p.message}</Text></Scroll>
    <NavBar scroll={scroll} title={p.title} back={p.back} /></View></NavPage>;
}

const dockItems: readonly LiquidTabItem[] = [
  { id: "discover", label: "探索", icon: "home" },
  { id: "library", label: "资料库", icon: "playlist" },
  { id: "me", label: "我的", icon: "user" },
];

const SUB_PILL_WIDTH = 16;

function SubSwitcher(p: {
  items: readonly string[];
  selected: number;
  progress: AnimatedNode;
  onCover?: boolean;
  select: (index: number) => void;
}) {
  const frames = signal<{ x: number; w: number }[]>(p.items.map(() => ({ x: 0, w: 0 })));
  const ready = () => frames().length === p.items.length && frames().every(f => f.w > 0);
  const indicatorX = computed(() => {
    const fs = frames();
    if (fs.length < 2 || !ready()) return 0;
    return p.progress.interpolate({
      inputRange: fs.map((_, i) => i),
      outputRange: fs.map(f => f.x + (f.w - SUB_PILL_WIDTH) / 2),
      extrapolate: "clamp",
    });
  });
  const indicatorScaleX = computed(() => {
    const max = Math.max(1, p.items.length - 1);
    const inputRange: number[] = [];
    const outputRange: number[] = [];
    for (let i = 0; i <= max * 2; i++) {
      inputRange.push(i * 0.5);
      outputRange.push(i % 2 === 0 ? 1 : 1.75);
    }
    return p.progress.interpolate({
      inputRange,
      outputRange,
      extrapolate: "clamp",
    });
  });

  function recordFrame(index: number, x: number, w: number) {
    const prev = frames();
    if (prev[index]?.x === x && prev[index]?.w === w) return;
    const next = prev.slice();
    next[index] = { x, w };
    frames.set(next);
  }

  return <View role="tablist" class="relative flex-row items-center gap-4">
    <Each of={p.items}>{(label, i) => {
      const idx = i();
      const active = () => p.selected === idx;
      const weight = computed(() => p.progress.interpolate({
        inputRange: [idx - 1, idx, idx + 1],
        outputRange: [0, 1, 0],
        extrapolate: "clamp",
      }));
      const inactiveOpacity = computed(() => weight().interpolate({
        inputRange: [0, 1],
        outputRange: [0.85, 0],
        extrapolate: "clamp",
      }));
      const scale = computed(() => weight().interpolate({
        inputRange: [0, 1],
        outputRange: [0.76, 1],
        extrapolate: "clamp",
      }));
      return <Button role="tab" selected={active()} accessibilityLabel={label()} onPress={() => p.select(idx)}
        onLayout={e => recordFrame(idx, e.bounds.origin.x, e.bounds.size.width)}
        class={`h-11 justify-center active:opacity-60 ${focus}`}>
        <View class="items-center justify-center"
          style={{ transformOrigin: "center center", transform: [{ scale: scale() }] }}>
          <Text class="text-[22px] font-medium text-muted-foreground"
            style={{
              lineHeight: 28,
              numberOfLines: 1,
              opacity: inactiveOpacity(),
              color: p.onCover ? "#ffffffcc" : undefined,
              textShadow: p.onCover ? [{ x: 0, y: 1, blur: 6, color: "#00000066" }] : undefined,
            }}>{label()}</Text>
          <Text class="absolute text-[22px] font-bold text-foreground"
            style={{
              lineHeight: 28,
              numberOfLines: 1,
              opacity: weight(),
              color: p.onCover ? "#ffffff" : undefined,
              textShadow: p.onCover ? [{ x: 0, y: 1, blur: 8, color: "#00000073" }] : undefined,
            }}>{label()}</Text>
        </View>
      </Button>;
    }}</Each>
    <If when={ready()}>
      <View class="absolute bottom-1 left-0 h-[3px] rounded-full bg-primary pointer-events-none"
        style={{
          width: SUB_PILL_WIDTH,
          backgroundColor: p.onCover ? "#ffffff" : undefined,
          transform: [{ translateX: indicatorX() }, { scaleX: indicatorScaleX() }],
        }} />
    </If>
  </View>;
}

function createSubPager(
  count: number,
  page: () => number,
  width: () => number,
  onSelect: (next: number) => void,
  onReveal: () => void,
) {
  const maxPage = Math.max(1, count - 1);
  const baseX = createAnimatedValue(0);
  const dragX = createAnimatedValue(0);
  const rawX = baseX.add(dragX);
  const translateX = computed(() => {
    const w = Math.max(1, width());
    return rawX.interpolate({ inputRange: [-maxPage * w, 0], outputRange: [-maxPage * w, 0], extrapolate: "clamp" });
  });
  const progress = computed(() => {
    const w = Math.max(1, width());
    return translateX().interpolate({ inputRange: [-maxPage * w, 0], outputRange: [maxPage, 0], extrapolate: "clamp" });
  });

  function goTo(next: number, animated = true) {
    dragX.set(0);
    const target = -next * width();
    if (!animated || reduceMotion()) baseX.set(target);
    else void baseX.spring(target, { stiffness: 380, damping: 34, mass: 1 });
  }

  function onPanStart() {
    onReveal();
  }

  function onPanEnd(e: PanEvent) {
    const w = Math.max(1, width());
    const start = page();
    const cur = Math.max(-maxPage * w, Math.min(0, -start * w + e.translation.x));
    baseX.set(cur);
    dragX.set(0);
    let next = start;
    if (!e.cancelled) {
      if (start < maxPage && (e.translation.x < -w * 0.25 || e.velocity.x < -420)) next = start + 1;
      else if (start > 0 && (e.translation.x > w * 0.25 || e.velocity.x > 420)) next = start - 1;
    }
    if (reduceMotion()) baseX.set(-next * w);
    else void baseX.spring(-next * w, { stiffness: 380, damping: 34, mass: 1 });
    if (next !== start) {
      Haptics.selection();
      onSelect(next);
    }
  }

  return {
    dragX,
    translateX,
    progress,
    goTo,
    // Fail quickly on vertical movement so inner pull-to-refresh is never cancelled by diagonal thumb drift.
    panActivation: () => {
      const current = page();
      return {
        activeOffsetX: 18,
        failOffsetY: 8,
        ...(current === 0 ? { direction: "left" as const } : current === maxPage ? { direction: "right" as const } : {}),
      };
    },
    onPanStart,
    onPanEnd,
  };
}

function Home(p: {
  core: Core; snapshot: PluginSnapshot; active: boolean; bottom: number; settingsContext: SettingsContext;
  dockCollapse: AnimatedNode; onDockCollapsed: (collapsed: boolean) => void; push: (route: MobileRoute) => void;
}) {
  const tab = signal(0), discoverSub = signal(0), librarySub = signal(0), creatingPlaylist = signal(false);
  // Lazy-mount secondary tabs and sub-pages on first visit so launch only attaches the active tab's view tree.
  const mounted = signal(1);
  const isMounted = (slot: number) => (mounted() & (1 << slot)) !== 0;
  function markMounted(slot: number) {
    const bit = 1 << slot;
    if ((mounted() & bit) === 0) mounted.set(mounted() | bit);
  }
  const pagerWidth = signal(windowSize().width);

  const sources = useSource(p, undefined, "homeSourceId");
  const current = () => sources.available().find(s => s.id === sources.selected());
  // Six retained scroll owners: 0=推荐, 1=分类, 2=歌单, 3=有声书, 4=收藏, 5=我的.
  const scrolls = Array.from({ length: 6 }, () => createHomeScroll());
  const activeSlot = () => tab() === 0 ? discoverSub() : tab() === 1 ? 2 + librarySub() : 5;
  const active = (slot: number) => p.active && activeSlot() === slot;
  const selectedScroll = () => scrolls[activeSlot()];

  const discoverPager = createSubPager(
    2,
    discoverSub,
    pagerWidth,
    next => { markMounted(next); discoverSub.set(next); scrolls[next].reset(); },
    () => markMounted(1),
  );
  const libraryPager = createSubPager(
    3,
    librarySub,
    pagerWidth,
    next => { markMounted(2 + next); librarySub.set(next); scrolls[2 + next].reset(); },
    () => { markMounted(2); markMounted(3); markMounted(4); },
  );

  function switchTab(next: number) {
    tab.set(next);
    markMounted(activeSlot());
    scrolls[activeSlot()].reset();
  }
  function switchDiscover(next: number) {
    if (next !== discoverSub()) Haptics.selection();
    markMounted(next);
    discoverSub.set(next);
    scrolls[next].reset();
    discoverPager.goTo(next);
  }
  function switchLibrary(next: number) {
    if (next !== librarySub()) Haptics.selection();
    markMounted(2 + next);
    librarySub.set(next);
    scrolls[2 + next].reset();
    libraryPager.goTo(next);
  }
  function resizePagers(next: number) {
    if (next <= 0 || next === pagerWidth()) return;
    pagerWidth.set(next);
    discoverPager.goTo(discoverSub(), false);
    libraryPager.goTo(librarySub(), false);
  }

  effect(() => {
    p.onDockCollapsed(p.active && selectedScroll().collapsed());
  });

  const headerPillStyle = () => {
    const dark = colorScheme() === "dark";
    return {
      backgroundColor: dark ? "#ffffff1f" : "#ffffff7a",
      borderWidth: 1,
      borderColor: dark ? "#ffffff36" : "#ffffffcc",
      boxShadow: [{ x: 0, y: 2, blur: 8, color: token("mobile-glass-shadow") }],
    };
  };
  const showSourcePicker = () => tab() === 0 || (tab() === 1 && librarySub() === 0);
  const audiobooksSky = signal(false);
  const libraryOverCover = () => tab() === 1 && librarySub() === 1 && audiobooksSky() && !scrolls[3].scrolled();
  const sourceControl = () => <If when={!!current()} else={
    <Button accessibilityLabel="添加音乐来源" onPress={() => p.push({ kind: "setting", page: "plugins", title: "来源与插件" })}
      class={`h-8 px-3 rounded-full flex-row items-center gap-1.5 active:opacity-60 ${focus}`}
      style={headerPillStyle()}>
      <Icon name="plug" class="size-3.5" color="muted-foreground" />
      <Text class="text-xs font-medium text-foreground">添加来源</Text>
    </Button>
  }>
    <SourcePicker pill sources={sources.available()} current={current()!}
      onSelect={id => void sources.select(id).catch(e => toast.show({ title: "保存来源失败", description: errorMessage(e), tone: "error" }))} />
  </If>;

  return <View class="flex-1 bg-background" onLayout={e => resizePagers(e.bounds.size.width)}>
    <View class={tab() === 0 ? "flex-1 overflow-hidden" : "hidden"}
      pan={{ x: discoverPager.dragX }} panActivation={discoverPager.panActivation()}
      onPanStart={discoverPager.onPanStart} onPanEnd={discoverPager.onPanEnd}>
      <View class="flex-1 flex-row items-stretch"
        style={{ width: pagerWidth() * 2, transform: [{ translateX: discoverPager.translateX() }] }}>
        <View class="h-full shrink-0 overflow-hidden" style={{ width: pagerWidth() }}>
          <DiscoverPage scroll={scrolls[0]} core={p.core} snapshot={p.snapshot} source={sources} active={active(0)} bottomInset={p.bottom} open={card => p.push(detailRoute(card))} />
        </View>
        <View class="h-full shrink-0 overflow-hidden" style={{ width: pagerWidth() }}>
          <If when={isMounted(1)}>
            <CategoriesPage scroll={scrolls[1]} core={p.core} source={current()} active={active(1)} bottom={p.bottom} push={p.push} />
          </If>
        </View>
      </View>
    </View>
    <If when={isMounted(2) || isMounted(3) || isMounted(4)}>
      <View class={tab() === 1 ? "flex-1 overflow-hidden" : "hidden"}
        pan={{ x: libraryPager.dragX }} panActivation={libraryPager.panActivation()}
        onPanStart={libraryPager.onPanStart} onPanEnd={libraryPager.onPanEnd}>
        <View class="flex-1 flex-row items-stretch"
          style={{ width: pagerWidth() * 3, transform: [{ translateX: libraryPager.translateX() }] }}>
          <View class="h-full shrink-0 overflow-hidden" style={{ width: pagerWidth() }}>
            <If when={isMounted(2)}>
              <PlaylistsPage scroll={scrolls[2]} core={p.core} snapshot={p.snapshot} sourceId={sources.selected()} active={active(2)} bottomInset={p.bottom} open={p.push} />
            </If>
          </View>
          <View class="h-full shrink-0 overflow-hidden" style={{ width: pagerWidth() }}>
            <If when={isMounted(3)}>
              <AudiobooksPage scroll={scrolls[3]} core={p.core} snapshot={p.snapshot} active={active(3)} bottomInset={p.bottom}
                onSky={audiobooksSky.set} open={p.push} />
            </If>
          </View>
          <View class="h-full shrink-0 overflow-hidden" style={{ width: pagerWidth() }}>
            <If when={isMounted(4)}>
              <FavoritesPage scroll={scrolls[4]} core={p.core} bottom={p.bottom} creating={creatingPlaylist} push={p.push} />
            </If>
          </View>
        </View>
      </View>
    </If>
    <If when={isMounted(5)}>
      <View class={tab() === 2 ? "flex-1" : "hidden"}><MePage {...p.settingsContext} homeScroll={scrolls[5]} active={active(5)} /></View>
    </If>

    <ScrollBackplate scroll={selectedScroll().y} height={homeHeaderHeight()} />
    <View class="absolute inset-x-0 flex-row items-center justify-between px-(--mobile-page-inset)"
      style={{ top: safeArea().top, height: 52, pointerEvents: "box-none" }}>
      <If when={tab() === 0}><SubSwitcher items={["推荐", "分类"]} selected={discoverSub()} progress={discoverPager.progress()} select={switchDiscover} /></If>
      <If when={tab() === 1}><SubSwitcher items={["歌单", "听书", "收藏"]} selected={librarySub()} progress={libraryPager.progress()} onCover={libraryOverCover()} select={switchLibrary} /></If>
      <If when={tab() === 2}><Text role="header" class="text-[22px] font-bold text-foreground">我的</Text></If>
      <If when={showSourcePicker()}>{sourceControl()}</If>
      <If when={tab() === 1 && librarySub() === 2}>
        <Button accessibilityLabel="新建本地歌单" onPress={() => creatingPlaylist.set(true)}
          class={`h-8 px-3 rounded-full flex-row items-center gap-1 active:opacity-60 ${focus}`}
          style={headerPillStyle()}>
          <Icon name="plus" class="size-3.5" color="primary" />
          <Text class="text-xs font-semibold text-primary">新建</Text>
        </Button>
      </If>
    </View>

    <LiquidTabBar items={dockItems} selected={tab()} select={switchTab}
      onDoubleTapActive={() => selectedScroll().scrollToTop()}
      onSearch={() => p.push({ kind: "search" })}
      collapse={p.dockCollapse} collapsed={selectedScroll().collapsed()} />
  </View>;
}

const exitWindow = 2000;

/** The three primary home tabs and search orb float over one shared navigation stack and transport. */
export function MobileShell() {
  const appearance = createAppearance(), settings = createSettings(), plugins = createPlugins();
  const stack = createNavStack<MobileRoute>([{ kind: "root" }]);
  const webUrl = signal(""), backup = backupSettings({ get core() { return plugins.core()!; } });
  const queueOpen = signal(false), mini = signal(false), expanded = signal(false), playerCovered = signal(false), dockCollapsed = signal(false);
  effect(() => {
    if (!expanded()) playerCovered.set(false);
  });
  const statusBar = (): StatusBar => ({ foreground: expanded() ? (hexToOklch(token("mobile-player-header-ink"))[0] > 0.5 ? "light" : "dark") : "auto" });
  const isRoot = () => stack.routes().length === 1;
  const fullPage = () => {
    const top = stack.routes().at(-1);
    return top?.kind === "setting" && top.page === "web";
  };
  const dockCollapse = createAnimatedValue(0);
  const miniLiftProgress = createAnimatedValue(1);
  effect(() => {
    const collapseTarget = dockCollapsed() ? 1 : 0;
    const liftTarget = isRoot() && !dockCollapsed() ? 1 : 0;
    if (reduceMotion()) {
      dockCollapse.set(collapseTarget);
      miniLiftProgress.set(liftTarget);
    } else {
      void dockCollapse.timing(collapseTarget, { duration: 240, easing: "easeOut" });
      void miniLiftProgress.timing(liftTarget, { duration: 240, easing: "easeOut" });
    }
  });
  const miniLift = computed(() => miniLiftProgress.mul(-LIQUID_DOCK_LIFT));

  const homeBottom = () => safeArea().bottom + LIQUID_DOCK_BOTTOM_GAP + LIQUID_DOCK_HEIGHT + 16
    + (mini() ? token("mobile-mini-height") + LIQUID_DOCK_MINI_GAP : 0);
  const subBottom = () => safeArea().bottom + 16
    + (mini() ? token("mobile-mini-height") + LIQUID_DOCK_BOTTOM_GAP : 0);
  const toastBottom = () => isRoot() && !dockCollapsed() ? homeBottom() : subBottom();
  const back = () => stack.pop(), push = (route: MobileRoute) => stack.push(route);
  if (platform.os === "android") {
    // At the root a stray back press would leave a playing app, so it only exits when repeated within the hint's lifetime.
    let lastPress = 0;
    cleanup(BackHandler.on("press", () => {
      if (stack.routes().length > 1) return false;
      const now = Date.now();
      if (now - lastPress < exitWindow) BackHandler.exitApp();
      else toast.show({ id: "mobile-exit-hint", title: "再按一次退出", timeout: exitWindow });
      lastPress = now;
      return true;
    }));
  }
  const homeContext: SettingsContext = {
    get core() { return plugins.core()!; }, settings, plugins, appearance, backup, webUrl, get bottom() { return homeBottom(); },
    back, open: (page, title, id, source, method) => push({ kind: "setting", page, title, id, source, method }),
  };
  const subContext: SettingsContext = {
    get core() { return plugins.core()!; }, settings, plugins, appearance, backup, webUrl, get bottom() { return subBottom(); },
    back, open: (page, title, id, source, method) => push({ kind: "setting", page, title, id, source, method }),
  };
  // Hide the occluded navigation stack while NowPlayingPage covers the screen so hidden Home
  // backdrop blur listeners stop recording and blurring the window behind the lyrics view.
  return <View class="flex-1 bg-background"><If when={androidNative}><HighRefreshView class="absolute size-px pointer-events-none" /></If><View class="flex-1" style={{ visibility: playerCovered() ? "hidden" : "visible" }}><NavStack state={stack} class="flex-1">{(route, index) => {
    const active = () => index() === stack.routes().length - 1;
    if (route.kind === "setting") return <SettingsScreen {...subContext} route={route} statusBar={statusBar()} />;
    if (route.kind === "detail") return <PlaceholderPage title={route.title} message="当前来源未提供详情" cover={route.cover} statusBar={statusBar()} bottom={subBottom()} back={back} />;
    const title = route.kind === "root" ? "首页" : route.kind === "search" ? "搜索" : route.kind === "me" ? "我的" : route.title;
    return <NavPage title={title} statusBar={statusBar()} headerVisible={false}>
      <If when={!!plugins.core() && !!settings.value()}>
        {() => {
          const core = plugins.core()!;
          switch (route.kind) {
            case "root": return <Home core={core} snapshot={plugins.value()} active={active()} bottom={homeBottom()} settingsContext={homeContext}
              dockCollapse={dockCollapse} onDockCollapsed={dockCollapsed.set} push={push} />;
            case "me": return <MePage {...subContext} />;
            case "search": return <SearchPage destination={route.destination} queue={() => queueOpen.set(true)} core={core} snapshot={plugins.value()} active={active()} bottomInset={subBottom()} back={back} open={card => push(detailRoute(card))} />;
            case "source": return <SourceDetailPage snapshot={plugins.value()} queue={() => queueOpen.set(true)} core={core} reference={route.reference} title={route.title} cover={route.cover} active={active()} bottomInset={subBottom()} back={back} open={card => push(detailRoute(card))} />;
            case "category": return <CategoryPage core={core} route={route} bottom={subBottom()} back={back} push={push} />;
            case "local": return <LocalDetailPage snapshot={plugins.value()} search={() => push({ kind: "search", destination: route.id })} queue={() => queueOpen.set(true)} core={core} id={route.id} bottom={subBottom()} back={back} />;
          }
        }}
      </If>
      <If when={!!plugins.core.error() || !!settings.core.error()}><Text role="alert" class="p-4 text-destructive">{String(plugins.core.error() || settings.core.error())}</Text></If>
    </NavPage>;
  }}</NavStack></View>
    <If when={!!plugins.core()}><MobileTransport queueOpen={queueOpen} core={plugins.core()!} hideBar={fullPage()} keepAwake={!!settings.value()?.preventScreenSleepOnPlayer} miniLift={miniLift()} expanded={expanded()} setExpanded={expanded.set} setCovered={playerCovered.set} setVisible={mini.set} /></If>
    <ToastOutlet root mobile bottom={toastBottom()} />
  </View>;
}
