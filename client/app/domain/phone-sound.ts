// Giving way to other sound on an Android phone (docs/briefing-player.md, 「Beside another app's sound」). Chrome asks
// Android to lower other sound while a short media element plays, and lowers or pauses that element when another app
// asks the same of it. The element here is never heard: it keeps the request standing, and what the phone does to it
// is read off it.

// Chrome asks other sound to lower, not to stop, only for an element of at most five seconds.
const KEPT_SECONDS = 4;
const KEPT_RATE = 24_000;
// The value every sample of the element holds, so that its peak tells the volume the phone gives it.
const KEPT_VALUE = 0.5;
const READ_MS = 100;
// A quieter reading is the seam of the loop.
const SILENT_BELOW = 0.02;
const LEVEL_STEP = 0.02;
// After another sound paused the element, other apps stay paused until the request is given up and made anew.
const REGAIN_MS = 300;

export type After = (ms: number, run: () => void) => () => void;

export interface KeeperElement {
  src: string;
  loop: boolean;
  readonly paused: boolean;
  play: () => Promise<void>;
  pause: () => void;
  load: () => void;
  removeAttribute: (name: string) => void;
  addEventListener: (type: "play" | "pause", run: () => void, options: { signal: AbortSignal }) => void;
}

export interface PhoneDeps {
  // The element, and what reads the peak of its sound.
  keeper: () => { element: KeeperElement; peak: () => number };
  after: After;
  hidden: () => boolean;
}

export interface PhoneEvents {
  // How loud to sound, from 0 to 1.
  level: (level: number) => void;
  paused: () => void;
  resumed: () => void;
}

export interface PhoneSound {
  hold: () => void;
  letGo: () => void;
  close: () => void;
}

const timer: After = (ms, run) => {
  const set = setTimeout(run, ms);

  return () => clearTimeout(set);
};

export function phoneDeps(context: AudioContext): PhoneDeps {
  return {
    keeper() {
      const element = new Audio();
      const analyser = context.createAnalyser();
      const samples = new Float32Array(256);

      analyser.fftSize = samples.length;
      // Led to no output, so the element is not heard.
      context.createMediaElementSource(element).connect(analyser);

      return {
        element,
        peak: () => {
          analyser.getFloatTimeDomainData(samples);

          return Math.max(...samples);
        }
      };
    },
    after: timer,
    hidden: () => document.visibilityState === "hidden"
  };
}

function keptSound(): Blob {
  const samples = KEPT_RATE * KEPT_SECONDS;
  const view = new DataView(new ArrayBuffer(44 + samples * 2));
  const text = (at: number, said: string): void => {
    for (let index = 0; index < said.length; index++) view.setUint8(at + index, said.charCodeAt(index));
  };

  text(0, "RIFF");
  view.setUint32(4, 36 + samples * 2, true);
  text(8, "WAVEfmt ");
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, KEPT_RATE, true);
  view.setUint32(28, KEPT_RATE * 2, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  text(36, "data");
  view.setUint32(40, samples * 2, true);

  for (let index = 0; index < samples; index++) view.setInt16(44 + index * 2, KEPT_VALUE * 0x8000, true);

  return new Blob([view.buffer], { type: "audio/wav" });
}

export function phoneSound(events: PhoneEvents, deps: PhoneDeps): PhoneSound {
  const { element, peak } = deps.keeper();
  const source = URL.createObjectURL(keptSound());
  const listening = new AbortController();
  // `paused` is the phone's doing, and `regaining` the wait before the request is made anew.
  let state: "idle" | "held" | "paused" | "regaining" = "idle";
  let level = 1;
  let calledOff = (): void => {};
  // Moves at every hold, so that the refusal of an earlier one changes nothing.
  let holds = 0;
  // Whether the element was read sounding since it was last held, which a refused request leaves it no time for.
  let sounded = false;

  const tell = (next: number): void => {
    level = next;
    events.level(next);
  };
  const read = (): void => {
    const heard = Math.min(1, peak() / KEPT_VALUE);

    sounded ||= heard >= SILENT_BELOW;
    if (heard >= SILENT_BELOW && Math.abs(heard - level) > LEVEL_STEP) tell(heard);

    calledOff = deps.after(READ_MS, read);
  };
  // Only a source taken away gives the request up; a pause alone keeps it.
  const drop = (): void => {
    calledOff();
    element.pause();
    element.removeAttribute("src");
    element.load();
    tell(1);
  };
  const hold = (): void => {
    if (state !== "idle") return;

    const turn = ++holds;

    state = "held";
    sounded = false;
    element.src = source;
    element.loop = true;
    // Refused, there is no request and the briefing sounds as it would without one.
    element.play().catch(() => {
      if (turn !== holds || state !== "held") return;

      state = "idle";
      calledOff();
    });
    calledOff = deps.after(READ_MS, read);
  };
  const letGo = (): void => {
    if (state === "idle") return;

    state = "idle";
    drop();
  };

  element.addEventListener("pause", () => {
    // Told late, so one of our own finds the element playing again or no longer held.
    if (state !== "held" || !element.paused) return;

    // Refused, as Android refuses a hidden page, so there is no request to answer and nothing to wait for.
    if (deps.hidden() && !sounded) {
      state = "idle";
      drop();

      return;
    }

    state = "paused";
    calledOff();
    events.paused();
  }, { signal: listening.signal });
  element.addEventListener("play", () => {
    if (state !== "paused") return;

    // Android refuses a hidden page a new request, so the one it has is kept, and other apps stay paused meanwhile.
    if (deps.hidden()) {
      state = "held";
      calledOff = deps.after(READ_MS, read);
      events.resumed();

      return;
    }

    state = "regaining";
    drop();
    calledOff = deps.after(REGAIN_MS, () => {
      state = "idle";
      hold();
      events.resumed();
    });
  }, { signal: listening.signal });

  return {
    hold,
    letGo,
    close() {
      listening.abort();
      letGo();
      URL.revokeObjectURL(source);
    }
  };
}
