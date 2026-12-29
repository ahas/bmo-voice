import type { DragBounds, DragPoint } from "bmo-ui/app/domain/floating-drag";
import type { Ref } from "vue";

// Where the briefing's player stands (docs/web.md, 「Messages」, the briefing's player). It is dragged like a
// picture-in-picture window through the shared layer's floating-drag module: it follows the pointer inside the page
// area, settles on the nearest of the four edges when let go, and where it was left on that edge is kept in this
// browser.

export type BriefingSide = "left" | "right" | "top" | "bottom";

// On the left or right edge `top` is the height it was left at, in pixels from the top of the page area; null is where
// it first stands, as low as the page area lets it, above whatever bar stands at the screen's foot. On the top or
// bottom edge `along` is how far along the edge it was left, from 0 at the left end to 1 at the right.
export type BriefingPosition = { side: "left" | "right"; top: number | null } | { side: "top" | "bottom"; along: number };

export const BRIEFING_POSITION_DEFAULT: BriefingPosition = { side: "right", top: null };

// What marks a bar at a screen's foot, which the player stands above.
export const SCREEN_FOOT = "[data-screen-foot]";
// What marks a bar held under a screen's title row, which the player stands below.
export const SCREEN_HEAD = "[data-screen-head]";

const POSITION_KEY = "bmo-web.briefing-player";
const POSITION_STATE = "bmo-briefing-position";

function barsOver(area: DOMRect, bars: readonly DOMRect[]): DOMRect[] {
  return bars.filter((bar) => bar.height > 0 && bar.top < area.bottom && bar.bottom > area.top);
}

/** How far up from the page area's foot the player keeps: the height of the tallest bar standing at that foot. */
export function footClearance(area: DOMRect, feet: readonly DOMRect[]): number {
  return Math.max(0, ...barsOver(area, feet).map((foot) => area.bottom - foot.top));
}

/** How far down from the page area's top the player keeps: the reach of the lowest bar held at that top. */
export function headClearance(area: DOMRect, heads: readonly DOMRect[]): number {
  return Math.max(0, ...barsOver(area, heads).map((head) => head.bottom - area.top));
}

/** Where a player let go at `at` settles: the edge nearest to it, the left and right ones winning a tie. */
export function settledPosition(at: DragPoint, bounds: DragBounds): BriefingPosition {
  const toLeft = at.left - bounds.minLeft;
  const toRight = bounds.maxLeft - at.left;
  const toTop = at.top - bounds.minTop;
  const toBottom = bounds.maxTop - at.top;

  if (Math.min(toLeft, toRight) <= Math.min(toTop, toBottom)) {
    return { side: toLeft < toRight ? "left" : "right", top: Math.round(at.top) };
  }

  const travel = bounds.maxLeft - bounds.minLeft;

  return { side: toTop < toBottom ? "top" : "bottom", along: travel > 0 ? toLeft / travel : 0.5 };
}

export function positionOf(raw: string | null): BriefingPosition {
  try {
    const parsed: unknown = raw === null ? null : JSON.parse(raw);

    if (parsed === null || typeof parsed !== "object") {
      return BRIEFING_POSITION_DEFAULT;
    }

    const held = parsed as { side?: unknown; top?: unknown; along?: unknown };

    if (held.side === "top" || held.side === "bottom") {
      const along = typeof held.along === "number" && Number.isFinite(held.along) ? Math.min(1, Math.max(0, held.along)) : 0.5;

      return { side: held.side, along };
    }

    return {
      side: held.side === "left" ? "left" : "right",
      top: typeof held.top === "number" && Number.isFinite(held.top) ? Math.max(0, Math.round(held.top)) : null
    };
  } catch {
    return BRIEFING_POSITION_DEFAULT;
  }
}

// The position kept in this browser, read once the player is on the page and written each time a drag settles.
export function useBriefingPosition(): { position: Ref<BriefingPosition>; keep: (next: BriefingPosition) => void } {
  const position = useState<BriefingPosition>(POSITION_STATE, () => BRIEFING_POSITION_DEFAULT);

  onMounted(() => {
    try {
      position.value = positionOf(window.localStorage.getItem(POSITION_KEY));
    } catch {
      // A browser that keeps nothing shows the player where it first stands.
    }
  });

  function keep(next: BriefingPosition): void {
    position.value = next;

    try {
      window.localStorage.setItem(POSITION_KEY, JSON.stringify(next));
    } catch {
      // A browser that refuses storage still keeps the player where it was left for this visit.
    }
  }

  return { position, keep };
}
