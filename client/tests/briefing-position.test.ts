import { describe, expect, test } from "bun:test";

// Where the briefing's player stands: what this browser kept is read back, a player let go settles on the nearest of
// the four edges, and it keeps clear of the bars held at the screen's head.

const { BRIEFING_POSITION_DEFAULT, headClearance, positionOf, settledPosition } = await import("../app/domain/briefing-position");

const WIDE = { minLeft: 24, maxLeft: 888, minTop: 72, maxTop: 724 };
const PHONE = { minLeft: 16, maxLeft: 56, minTop: 72, maxTop: 724 };

const box = (top: number, height: number) => ({ top, height, bottom: top + height }) as DOMRect;

describe("the kept position", () => {
  test("reads a height kept on a side as it was", () => {
    expect(positionOf('{"side":"left","top":240}')).toEqual({ side: "left", top: 240 });
  });

  test("reads back a place kept on the top or bottom edge", () => {
    for (const kept of [{ side: "top", along: 0.5 }, { side: "bottom", along: 0.2 }] as const) {
      expect(positionOf(JSON.stringify(kept))).toEqual(kept);
    }
  });

  test("holds a bad place along an edge inside it", () => {
    expect(positionOf('{"side":"top","along":7}')).toEqual({ side: "top", along: 1 });
    expect(positionOf('{"side":"bottom","along":"x"}')).toEqual({ side: "bottom", along: 0.5 });
  });

  test("takes the default for what cannot be read", () => {
    for (const raw of [null, "nonsense", "7"]) expect(positionOf(raw)).toEqual(BRIEFING_POSITION_DEFAULT);
  });
});

describe("a player let go", () => {
  test("stays in the middle of the top edge", () => {
    expect(settledPosition({ left: 456, top: 72 }, WIDE)).toEqual({ side: "top", along: 0.5 });
    expect(settledPosition({ left: 36, top: 72 }, PHONE)).toEqual({ side: "top", along: 0.5 });
  });

  test("goes from inside the page to the nearest edge", () => {
    expect(settledPosition({ left: 100, top: 400 }, WIDE)).toEqual({ side: "left", top: 400 });
    expect(settledPosition({ left: 800, top: 400.4 }, WIDE)).toEqual({ side: "right", top: 400 });
    expect(settledPosition({ left: 456, top: 200 }, WIDE)).toEqual({ side: "top", along: 0.5 });
    expect(settledPosition({ left: 240, top: 600 }, WIDE)).toEqual({ side: "bottom", along: 0.25 });
  });

  test("takes the side in a corner", () => {
    expect(settledPosition({ left: 24, top: 72 }, WIDE)).toEqual({ side: "left", top: 72 });
  });
});

describe("the bars at the screen's head", () => {
  test("are kept clear of by the reach of the lowest one standing", () => {
    const area = box(100, 600);

    expect(headClearance(area, [box(150, 40), box(190, 50), box(300, 0), box(900, 40)])).toBe(140);
    expect(headClearance(area, [])).toBe(0);
  });
});
