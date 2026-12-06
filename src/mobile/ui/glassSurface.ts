import { pixelRatio, platform, token, type ViewStyle } from "nsh";

function supportsBackdropBlur() {
  if (platform.name === "harmonyos") return true;
  if (platform.os === "android") return Number(platform.version) >= 31;
  if (platform.os !== "web") return platform.os === "ios" || platform.os === "macos";
  const { CSS } = globalThis as { CSS?: { supports(property: string, value: string): boolean } };
  return CSS?.supports("backdrop-filter", "blur(24px)") || CSS?.supports("-webkit-backdrop-filter", "blur(24px)");
}

const blur = supportsBackdropBlur();
const backdropFilter = "blur(24px)";

/** The system glass material shared by sticky headers and floating controls. */
export function glassMaterial(): ViewStyle {
  return {
    glassEffect: "regular", backdropFilter,
    backgroundColor: token(blur ? "mobile-glass-surface" : "mobile-group-surface"),
  };
}

/** A flat bar uses a single physical pixel to separate scrolling content from its controls. */
export function topBarMaterial(page: "discover" | "detail"): ViewStyle {
  const material = page === "discover" ? glassMaterial() : {
    backdropFilter, backgroundColor: token(blur ? "mobile-detail-bar-surface" : "background"),
  };
  return { ...material, borderBottomWidth: 1 / pixelRatio(), borderColor: token("border") };
}

/** A thin edge defines the selected tab over both the page and the sticky glass header. */
export function glassSurface(variant: "floating" | "tab" = "floating"): ViewStyle {
  const tab = variant === "tab";
  // The active tab pill sits inside an already-blurred glass capsule; omitting a nested
  // backdropFilter avoids a redundant full-window blur pass on every Android frame.
  return {
    ...(tab ? { backgroundColor: token("mobile-home-tab-tint") } : glassMaterial()),
    borderWidth: tab ? 1 / pixelRatio() : 1, borderColor: token(tab ? "mobile-home-tab-edge" : "mobile-glass-highlight"),
    boxShadow: [{ x: 0, y: tab ? 1 : token("mobile-glass-shadow-offset"), blur: tab ? 3 : token("mobile-glass-shadow-blur"),
      color: token(tab ? "mobile-home-tab-shadow" : "mobile-glass-shadow") }],
  };
}
