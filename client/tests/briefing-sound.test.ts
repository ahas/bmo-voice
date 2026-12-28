import { GlobalRegistrator } from "@happy-dom/global-registrator";
import { afterAll, beforeAll, describe, expect, test } from "bun:test";

import { elementSound } from "../app/domain/briefing";
import { PHONE_BEAT_MS, PHONE_PAUSE_LIMIT_MS } from "../app/domain/quiet-sound";

import type { BriefingSound } from "../app/domain/briefing";
import type { KeeperElement } from "../app/domain/phone-sound";
import type { QuietRoute } from "../app/domain/quiet-sound";

beforeAll(() => GlobalRegistrator.register());
afterAll(() => GlobalRegistrator.unregister());

const unheard = { playing: () => undefined, paused: () => undefined, waits: () => undefined, gaveWay: () => undefined, ended: () => undefined, failed: () => undefined };

// The page's element with its place and its length in the test's hand; loading it forgets its place, as a browser does.
function soundAt(place: number, length: number) {
  const seen = { at: place, loads: 0 };
  // What the page told of it, and what the browser says of it.
  const told = { thaws: 0 };
  const says: { paused: boolean; ended: boolean; error: object | null } = { paused: true, ended: false, error: null };
  const sound = elementSound("/sound", { ...unheard, thawed: () => (told.thaws += 1) });
  const element = document.body.querySelector<HTMLAudioElement>("audio:last-of-type")!;

  Object.defineProperties(element, {
    currentTime: { get: () => seen.at, set: (to: number) => (seen.at = to) },
    duration: { get: () => length },
    paused: { get: () => says.paused },
    ended: { get: () => says.ended },
    error: { get: () => says.error },
    play: { value: async () => void (says.paused = false) },
    load: {
      value: () => {
        seen.at = 0;
        seen.loads += 1;
        says.error = null;
        says.paused = true;
      }
    }
  });

  return { sound, seen, told, says };
}

const thaw = () => document.dispatchEvent(new Event("resume"));
const comeBack = (persisted: boolean) => window.dispatchEvent(Object.assign(new Event("pageshow"), { persisted }));

describe("a briefing's sound in a page the browser froze", () => {
  test.each([
    ["thaws", thaw],
    ["comes back by the back button", () => comeBack(true)]
  ])("is loaded again at its place where its length was not known, once the page %s", (_, back) => {
    const { sound, seen } = soundAt(3.99, Infinity);

    back();

    expect(seen).toEqual({ at: 3.99, loads: 1 });
    sound.release();
  });

  test.each([
    ["its length is known", 3.99, 27, thaw],
    ["it had not begun", 0, Infinity, thaw],
    ["the page is only shown for the first time", 3.99, Infinity, () => comeBack(false)]
  ])("is left alone where %s", (_, place, length, back) => {
    const { sound, seen } = soundAt(place, length);

    back();

    expect(seen).toEqual({ at: place, loads: 0 });
    sound.release();
  });

  test.each([
    ["its length was not known, as loading it again pauses it", 3.99, Infinity, { paused: false }, 1],
    ["the browser left it paused", 3.99, 27, { paused: true }, 1],
    ["it plays on by itself", 3.99, 27, { paused: false }, 0],
    ["it had not begun", 0, Infinity, { paused: true }, 0],
    ["it had ended", 27, Infinity, { paused: true, ended: true }, 0]
  ])("is told to stand still or not where %s", (_, place, length, state, thaws) => {
    const { sound, told, says } = soundAt(place, length);

    Object.assign(says, state);
    thaw();

    expect(told.thaws).toBe(thaws);
    sound.release();
  });

  test("is loaded again at its place by a press after that failed, within the press, and only then", () => {
    const { sound, seen, says } = soundAt(3.99, Infinity);

    thaw();
    seen.at = 0;
    says.error = {};
    void sound.play();
    expect(seen).toEqual({ at: 3.99, loads: 2 });
    expect(says.paused).toBe(false);

    void sound.play();
    expect(seen.loads).toBe(2);
    sound.release();
  });

  test("is not loaded again once it was let go", () => {
    const { sound, seen } = soundAt(3.99, Infinity);

    sound.release();
    const { loads } = seen;
    thaw();

    expect(seen.loads).toBe(loads);
  });
});

// The page's audio, which runs when asked unless the test says the browser holds it back.
class PageAudio {
  static runs = true;
  static last: PageAudio | null = null;
  state = "suspended";
  currentTime = 0;
  destination = {};
  heard = false;
  level = 1;

  constructor() {
    PageAudio.last = this;
  }

  resume(): Promise<void> {
    if (!PageAudio.runs) return new Promise(() => undefined);

    this.state = "running";

    return Promise.resolve();
  }

  suspend = async () => void (this.state = "suspended");
  close = async () => void (this.state = "closed");
  createMediaStreamSource = () => ({ connect: () => undefined, disconnect: () => undefined });
  createAnalyser = () => ({ connect: () => undefined, getByteFrequencyData: () => undefined });
  createGain = () => ({
    gain: { setTargetAtTime: (level: number) => (this.level = level) },
    connect: () => (this.heard = true),
    disconnect: () => (this.heard = false)
  });
}

// The element that keeps the request for the phone's sound, as the phone works it.
class Keeper implements KeeperElement {
  src = "";
  loop = false;
  paused = true;
  refuses = false;
  peak = 0.5;
  private readonly heard = new EventTarget();
  private reads: (() => void)[] = [];

  addEventListener(type: "play" | "pause", run: () => void, options: { signal: AbortSignal }): void {
    this.heard.addEventListener(type, run, options);
  }

  play(): Promise<void> {
    if (this.refuses) return Promise.reject(new Error("NotAllowedError"));

    this.paused = false;
    this.heard.dispatchEvent(new Event("play"));

    return Promise.resolve();
  }

  pause(): void {
    if (this.paused) return;

    this.paused = true;
    this.heard.dispatchEvent(new Event("pause"));
  }

  load(): void {}

  removeAttribute(): void {
    this.src = "";
  }

  // Whether the request for the phone's sound stands.
  get held(): boolean {
    return this.src !== "";
  }

  after = (_: number, run: () => void): (() => void) => {
    this.reads.push(run);

    return () => void (this.reads = this.reads.filter((one) => one !== run));
  };

  // Runs what it waits for: a reading of its level, or the request made anew.
  tick(): void {
    for (const run of this.reads.splice(0)) run();
  }

  // The phone plays it again, once the sound it paused it for is done.
  phoneGoesOn(): void {
    void this.play();
    this.tick();
  }
}

function shownPage(state: "visible" | "hidden"): void {
  Object.defineProperty(document, "visibilityState", { configurable: true, get: () => state });
  document.dispatchEvent(new Event("visibilitychange"));
}

// A briefing's sound on a route of its own, with what it told and what became of its element.
function besideMusic(route: QuietRoute, talking: () => boolean = () => false, wait: (ms: number) => Promise<void> = async () => undefined) {
  PageAudio.runs = true;
  PageAudio.last = null;
  Object.assign(globalThis, { AudioContext: PageAudio });
  shownPage("visible");

  const told: string[] = [];
  const handlers = { ...unheard, playing: () => told.push("playing"), paused: () => told.push("paused") };
  const keeper = new Keeper();
  const keeping = () => ({ keeper: () => ({ element: keeper, peak: () => keeper.peak }), after: keeper.after, hidden: () => document.visibilityState === "hidden" });
  const sound = elementSound("/sound", handlers, { route, talking, wait, keeping });
  const element = [...document.body.querySelectorAll("audio")].at(-1)!;
  const says = { paused: true, starts: 0, error: null as object | null, length: 27, at: 0 };
  const track = { readyState: "live", stop: () => undefined };

  Object.defineProperties(element, {
    paused: { get: () => says.paused },
    ended: { get: () => false },
    error: { get: () => says.error },
    duration: { get: () => says.length },
    currentTime: { get: () => says.at, set: (to: number) => (says.at = to) },
    readyState: { get: () => HTMLMediaElement.HAVE_METADATA },
    captureStream: { value: () => ({ getAudioTracks: () => [track], getTracks: () => [track] }) },
    play: {
      value: async () => {
        says.paused = false;
        says.starts += 1;
        element.dispatchEvent(new Event("playing"));
      }
    },
    pause: {
      value: () => {
        if (says.paused) return;

        says.paused = true;
        element.dispatchEvent(new Event("pause"));
      }
    },
    load: { value: () => void (says.paused = true) }
  });

  return { sound, element, says, told, keeper };
}

// Whether the phone hears the element itself, and whether it hears the copy.
const hears = (element: HTMLAudioElement) => ({ element: !element.muted, copy: PageAudio.last?.heard === true });

const captured = (silencing: boolean): QuietRoute => ({ kind: "captured", handsOver: () => silencing });

describe("a briefing's sound through a copy of its element", () => {
  test("leaves the element muted, and a muted device cuts the copy off and takes the player's mark", async () => {
    const { sound, element } = besideMusic(captured(true));

    await sound.play();
    expect(hears(element)).toEqual({ element: false, copy: true });

    sound.muted = true;
    expect(hears(element)).toEqual({ element: false, copy: false });
    expect(element.dataset.player).toBeUndefined();

    sound.muted = false;
    expect(hears(element)).toEqual({ element: false, copy: true });
    expect(element.dataset.player).toBe("");
    sound.release();
  });

  test("is refused, its element never started, where the page's audio does not run", async () => {
    const { sound, says, told } = besideMusic(captured(true));

    PageAudio.runs = false;

    await expect(sound.play()).rejects.toMatchObject({ name: "NotAllowedError" });
    expect(says.starts).toBe(0);
    expect(told).toEqual([]);
    sound.release();
  });

  test("starts silent on a muted device with no page audio", async () => {
    const { sound, says } = besideMusic(captured(true));

    PageAudio.runs = false;
    sound.muted = true;
    await sound.play();

    expect(says.starts).toBe(1);
    sound.release();
  });

  test("is paused, not started, by a pause that comes before the page's audio runs", async () => {
    const { sound, says, told } = besideMusic(captured(true));

    PageAudio.runs = false;
    const starting = sound.play();

    expect(sound.paused).toBe(false);
    sound.pause();

    await expect(starting).rejects.toMatchObject({ name: "AbortError" });
    expect(says.starts).toBe(0);
    expect(told).toEqual(["paused"]);
    sound.release();
  });

  test.each([
    ["is handed to the element where the system silences the copy", true, false, { element: true, copy: false }],
    ["goes on as the copy where the system lets it", false, false, { element: false, copy: true }],
    ["stays silent where the device muted it", true, true, { element: false, copy: false }]
  ])("%s once the page hides", async (_, silencing, muted, heard) => {
    const { sound, element } = besideMusic(captured(silencing));

    sound.muted = muted;
    await sound.play();
    shownPage("hidden");

    expect(hears(element)).toEqual(heard);
    sound.release();
  });

  test("starts on the element itself on a page already hidden", async () => {
    const { sound, element } = besideMusic(captured(true));

    shownPage("hidden");
    await sound.play();

    expect(hears(element)).toEqual({ element: true, copy: false });
    sound.release();
  });

  test("is heard from the element itself once loaded again", async () => {
    const { sound, element, says } = besideMusic(captured(true));

    await sound.play();
    says.error = {};
    says.paused = true;
    await sound.play();

    expect(element.muted).toBe(false);
    expect(PageAudio.last!.state).toBe("closed");
    sound.release();
  });
});

describe("a briefing beside other sound on a phone that lowers it", () => {
  async function playing() {
    const waits: (() => void)[] = [];
    const one = besideMusic(captured(true), () => false, () => new Promise((go) => waits.push(go)));

    await one.sound.play();

    // Lets as many of the sound's waits end.
    const beat = async (times = 1) => {
      for (let time = 0; time < times; time += 1) {
        waits.shift()?.();
        await Promise.resolve();
        await Promise.resolve();
      }
    };

    return { ...one, beat };
  }

  test.each([
    ["it is paused", (sound: BriefingSound) => sound.pause()],
    ["the device mutes it", (sound: BriefingSound) => void (sound.muted = true)],
    ["it is let go", (sound: BriefingSound) => sound.release()],
    ["the page hides and hands it over", () => shownPage("hidden")],
    ["it is loaded again", () => thaw()],
    ["it ends", (_: BriefingSound, element: HTMLAudioElement) => void element.dispatchEvent(new Event("ended"))]
  ])("keeps the request as it is heard, and no longer once %s", async (_, end) => {
    const { sound, element, says, keeper } = await playing();

    expect(keeper.held).toBe(true);

    // A thaw loads it again only where it had begun with no length known.
    Object.assign(says, { at: 3, length: Infinity });
    end(sound, element);

    expect(keeper.held).toBe(false);
    sound.release();
  });

  test("makes the request again once unmuted", async () => {
    const { sound, keeper } = await playing();

    sound.muted = true;
    sound.muted = false;

    expect(keeper.held).toBe(true);
    sound.release();
  });

  test("is as loud as the phone lets it be", async () => {
    const { sound, keeper } = await playing();

    keeper.peak = 0.1;
    keeper.tick();

    expect(PageAudio.last!.level).toBe(0.2);
    sound.release();
  });

  test("stands still, told as no pause, while the phone pauses it, and goes on", async () => {
    const { sound, says, told, keeper, beat } = await playing();

    keeper.pause();
    await beat(5);

    expect([says.paused, sound.paused, PageAudio.last!.state]).toEqual([true, false, "running"]);

    keeper.phoneGoesOn();

    expect([says.paused, says.starts, keeper.held]).toEqual([false, 2, true]);
    expect(told).toEqual(["playing", "playing"]);
    sound.release();
  });

  test("stands paused where the phone does not let it go on", async () => {
    const { sound, told, keeper, beat } = await playing();

    keeper.pause();
    await beat(PHONE_PAUSE_LIMIT_MS / PHONE_BEAT_MS);

    expect([sound.paused, keeper.held]).toEqual([true, false]);
    expect(told).toEqual(["playing", "paused"]);
    sound.release();
  });

  test.each([
    ["pauses it", (sound: BriefingSound) => sound.pause(), { paused: true, told: ["playing", "paused"] }],
    ["plays it", (sound: BriefingSound) => void sound.play(), { paused: false, told: ["playing", "playing"] }],
    ["mutes it, which leaves it playing", (sound: BriefingSound) => void (sound.muted = true), { paused: false, told: ["playing", "playing"] }]
  ])("is the reader's again where one %s meanwhile", async (_, press, after) => {
    const { sound, says, told, keeper, beat } = await playing();

    keeper.pause();
    press(sound);
    await beat(PHONE_PAUSE_LIMIT_MS / PHONE_BEAT_MS);
    keeper.phoneGoesOn();

    expect({ paused: says.paused, told }).toEqual(after);
    sound.release();
  });

  test("is handed to the element only as it goes on, where the page hid meanwhile", async () => {
    const { sound, element, keeper } = await playing();

    keeper.pause();
    shownPage("hidden");

    expect(element.muted).toBe(true);

    keeper.phoneGoesOn();

    expect(hears(element)).toEqual({ element: true, copy: false });
    expect(keeper.held).toBe(false);
    sound.release();
  });

  test("stands paused where another player of the page starts meanwhile", async () => {
    const { sound, told, keeper } = await playing();
    const other = document.body.appendChild(document.createElement("audio"));

    other.dataset.player = "";
    keeper.pause();
    other.dispatchEvent(new Event("play"));
    keeper.phoneGoesOn();

    expect(sound.paused).toBe(true);
    expect(told).toEqual(["playing", "paused"]);
    other.remove();
    sound.release();
  });

  test("plays where the phone refuses the request", async () => {
    const { sound, says, keeper } = besideMusic(captured(true));

    keeper.refuses = true;
    await sound.play();

    expect(says.paused).toBe(false);
    sound.release();
  });
});

describe("a briefing's sound under an audio session", () => {
  function session(talking: () => boolean = () => false) {
    const set = { type: "auto" };

    return { set, ...besideMusic({ kind: "session", session: set }, talking) };
  }

  test.each([
    ["the page hides", () => shownPage("hidden")],
    ["it is paused", (sound: BriefingSound) => sound.pause()],
    ["the device mutes it", (sound: BriefingSound) => void (sound.muted = true)],
    ["it is let go", (sound: BriefingSound) => sound.release()],
    ["it ends", (_: BriefingSound, element: HTMLAudioElement) => void element.dispatchEvent(new Event("ended"))]
  ])("mixes with other sound as it plays, and no longer once %s", async (_, end) => {
    const { sound, element, set } = session();

    await sound.play();
    expect(set.type).toBe("transient");

    end(sound, element);
    expect(set.type).toBe("auto");
    sound.release();
  });

  test("gives the session back as a live talk begins, and leaves it alone during one", async () => {
    let talk = false;
    const { sound, set } = session(() => talk);

    await sound.play();
    talk = true;
    // As the desk tells each briefing of a talk beginning, one it does not silence too.
    sound.muted = false;
    expect(set.type).toBe("auto");

    sound.pause();
    await sound.play();
    expect(set.type).toBe("auto");
    sound.release();
  });
});
