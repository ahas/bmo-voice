<template>
  <!-- The voice briefing playing, as a small player floating over the page area like a picture-in-picture window,
       first at the bottom right on the content's gutter above whatever bar stands at the screen's foot, and dragged
       from there to any edge of the page area (docs/web.md, 「Messages」, the briefing's player). Its press pauses the sound or plays one waiting,
       its title leads to the line it speaks over how far it has played, with a word before it while it waits its turn
       behind another tab, its mute keeps this device's briefings silent, and its close mark stops the listening. Its
       surface swells with the sound, and its words, marks and the library's buttons take the dark theme the frame
       stands in, so a ghost button's hover and press read on it. It is hidden while this tab holds a live talk. -->
  <Transition name="bmo-briefing" type="animation">
    <!-- It stands over every sheet, so a press on it is outside none of them (bmo-ui's overlays, what floats over every
         layer): on a phone its close mark's tap closes it alone, and the panel or dialog under it stays. -->
    <PipFrame
      v-if="shown !== null && !talking"
      ref="pip"
      data-briefing-popup
      data-over-layers
      role="group"
      :aria-label="$t('voice.briefing.label.title')"
      :surface-scale="swell"
      class="absolute w-72 max-w-[calc(100%-2*var(--bmo-gutter))] touch-none gap-2 p-1.5 [--bmo-gutter:1rem] sm:[--bmo-gutter:1.5rem]"
      :class="dragAt === null ? '' : 'cursor-grabbing'"
      :style="placed"
      @pointerdown="drag.grab"
      @click.capture="drag.swallow"
    >
      <!-- Back puts it away as it puts away anything floating over the screen: it stops the listening. -->
      <BriefingBack @back="shown.stop()" />

      <!-- The library's square icon button, the visualiser drawn at the library's icon size in the play mark's place. -->
      <HintTip :text="pressLabel" press class="shrink-0">
        <UButton color="neutral" variant="ghost" square data-briefing-press :aria-label="pressLabel" @click="press">
          <UIcon v-if="waitsForTurn" name="i-material-symbols-hourglass-top" class="size-5" />
          <UIcon v-else-if="waitsForPress" name="i-material-symbols-play-arrow-rounded" class="size-5" />
          <span v-else aria-hidden="true" class="flex size-5 items-center justify-center gap-0.5">
            <span v-for="(bar, index) in bars" :key="index" class="w-0.5 rounded-full bg-inverted" :style="{ height: `${barHeight(bar)}px` }" />
          </span>
        </UButton>
      </HintTip>

      <span class="flex min-w-0 flex-1 flex-col gap-1.5">
        <HintTip :text="$t('voice.briefing.action.open')" press class="min-w-0">
          <button type="button" data-briefing-title class="block w-full cursor-pointer truncate rounded-sm text-start text-sm text-highlighted hover:underline focus-inset" @click="go">
            <template v-if="waitsForTurn">{{ $t("voice.briefing.status.waiting") }} · </template>{{ title }}
          </button>
        </HintTip>
        <span
          role="progressbar"
          data-briefing-progress
          aria-valuemin="0"
          aria-valuemax="100"
          :aria-valuenow="Math.round(played * 100)"
          :aria-valuetext="playedText"
          :aria-label="$t('voice.briefing.label.title')"
          class="block h-1 overflow-hidden rounded-full bg-accented"
        >
          <span class="block h-full rounded-full bg-inverted" :style="{ width: `${played * 100}%` }" />
        </span>
      </span>

      <!-- This device's mute, its mark the state: a speaker while briefings play aloud here, one struck through while
           they play without a sound. -->
      <HintTip :text="muteLabel" press class="shrink-0">
        <UButton
          :icon="muted ? 'i-material-symbols-volume-off-rounded' : 'i-material-symbols-volume-up-rounded'"
          color="neutral"
          variant="ghost"
          data-briefing-mute
          :aria-label="muteLabel"
          @click="keepMute(!muted)"
        />
      </HintTip>

      <HintTip :text="$t('voice.briefing.action.stop')" press class="shrink-0">
        <UButton
          icon="i-material-symbols-close"
          color="neutral"
          variant="ghost"
          data-briefing-stop
          :aria-label="$t('voice.briefing.action.stop')"
          @click="shown.stop()"
        />
      </HintTip>
    </PipFrame>
  </Transition>
</template>

<script setup lang="ts">
import { useI18n } from "vue-i18n";

import { barsOf, BRIEFING_BARS, BRIEFING_FFT, briefingState, liveTalkingState, swayingBars, swellOf } from "../domain/briefing";
import { useBriefingMute } from "../domain/briefing-mute";
import { footClearance, headClearance, SCREEN_FOOT, SCREEN_HEAD, settledPosition, useBriefingPosition } from "../domain/briefing-position";
import { useFloatingDrag } from "bmo-ui/app/domain/floating-drag";
import { useNarrow } from "bmo-ui/app/domain/screen";

import type { DragBounds } from "bmo-ui/app/domain/floating-drag";
import type { ComponentPublicInstance } from "vue";

// The page area it floats over: it stands in a box laid over that area, so the bar at the area's foot is read there.
const props = defineProps<{ area: HTMLElement | null }>();

const { t } = useI18n();
const shown = briefingState();
const talking = liveTalkingState();

// A sound that stopped short of playing — paused by another player, or refused by a browser that
// will not start one nobody pressed for — waits for a press, and the visualiser's place says so.
const waitsForPress = computed(() => shown.value?.phase === "paused" || shown.value?.phase === "blocked");
// One waiting its turn plays by itself once it comes, and a press asks for it over the page's own sound as well.
const waitsForTurn = computed(() => shown.value?.phase === "waiting");
const plays = computed(() => waitsForPress.value || waitsForTurn.value);
const pressLabel = computed(() => (plays.value ? t("voice.briefing.action.listen") : t("voice.briefing.action.pause")));
const title = computed(() => shown.value?.title ?? t("voice.briefing.label.title"));

// This device's mute (docs/web.md, 「Messages」, the briefing's player, 「Muted on this device」): the press names what
// it will do, and the desk follows the mute as it changes.
const { muted, keep: keepMute } = useBriefingMute();
const muteLabel = computed(() => (muted.value ? t("voice.briefing.action.unmute") : t("voice.briefing.action.mute")));

// How far the sound has played, from nought to one, and the same in minutes and seconds.
const played = ref(0);
const playedText = ref("");

function clockOf(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));

  return `${Math.floor(whole / 60)}:${String(whole % 60).padStart(2, "0")}`;
}

function readPlayed(): void {
  const at = shown.value?.position() ?? null;

  played.value = at === null ? 0 : Math.min(1, at.at / at.length);
  playedText.value = at === null ? "" : t("voice.briefing.label.played", { at: clockOf(at.at), length: clockOf(at.length) });
}

// The bars at rest, while the sound loads, and the still shape a reader who asked for less movement
// is shown while it plays.
const RESTING = Array.from({ length: BRIEFING_BARS }, () => 0);
const STILL = [0.4, 0.7, 1, 0.7, 0.4];
const BAR_MIN_PX = 4;
const BAR_MAX_PX = 20;

const bars = ref<number[]>(RESTING);
const still = useNarrow("(prefers-reduced-motion: reduce)");
const bins = new Uint8Array(BRIEFING_FFT / 2);

// The surface behind the presses swells from its middle with the bars, so at rest, still or silent it
// stands at its own size; the stylesheet eases each frame into the next.
const swell = computed(() => (still.value ? 1 : swellOf(bars.value)));

function barHeight(bar: number): number {
  return Math.round(BAR_MIN_PX + Math.min(1, Math.max(0, bar)) * (BAR_MAX_PX - BAR_MIN_PX));
}

// One frame of the visualiser and of how far the sound has played: the sound's own spectrum where the browser gives
// it, the bars swaying on their own where it does not. It runs only while the sound plays.
let frame: number | null = null;

function draw(now: number): void {
  const playing = shown.value;

  frame = null;
  readPlayed();

  if (playing === null || playing.phase !== "playing") {
    bars.value = RESTING;

    return;
  }

  // Bars at rest for a sound played without one, which moves nothing since nobody hears it, and still bars for a reader
  // who asked for less movement, while how far it has played goes on being read.
  const heard = playing.heard();

  if (!heard || still.value) {
    bars.value = heard ? STILL : RESTING;
    frame = requestAnimationFrame(draw);

    return;
  }

  bars.value = playing.levels(bins) ? barsOf(bins) : swayingBars(now / 1000);
  frame = requestAnimationFrame(draw);
}

if (import.meta.client) {
  watch(
    () => [shown.value?.phase ?? null, still.value] as const,
    () => {
      if (frame !== null) {
        cancelAnimationFrame(frame);
      }

      frame = requestAnimationFrame(draw);
    },
    { immediate: true }
  );

  onScopeDispose(() => {
    if (frame !== null) {
      cancelAnimationFrame(frame);
    }
  });
}

// Its press: a sound waiting for one is played, and one playing or loading is paused; only the close mark, which
// stops the listening, or the sound's end takes it down.
function press(): void {
  const now = shown.value;

  if (now === null) return;

  if (plays.value) now.play();
  else now.pause();
}

// Its title leads to the line it speaks, in its room, and leaves it playing.
async function go(): Promise<void> {
  const now = shown.value;

  if (now !== null) await navigateTo(now.to);
}

// Where it stands. At rest it is held to the edge it was left on. On the left or right it keeps the gutter and the
// height it was left at — where it first stands, as low as it may — which the stylesheet pulls inside the page area
// between the bars at its top and foot, so a page area that shrinks shows it as low as it allows without losing the
// height kept for a taller one. On the top or bottom it keeps its share of the way along the edge, which the
// stylesheet works out again whenever the page area's width changes.
const { position, keep } = useBriefingPosition();
const pip = ref<ComponentPublicInstance | null>(null);
const player = computed<HTMLElement | null>(() => (pip.value?.$el instanceof HTMLElement ? pip.value.$el : null));
const dragAt = ref<{ left: number; top: number } | null>(null);
const height = ref(0);
// How far up from the page area's foot and down from its top it keeps, clear of the bars standing there.
const foot = ref(0);
const head = ref(0);

watch(player, (element) => {
  if (element !== null) {
    height.value = element.offsetHeight;
    measureBars();
  }
});

function measureBars(): void {
  const area = props.area;

  if (area === null || player.value === null) return;

  const box = area.getBoundingClientRect();
  const rects = (mark: string) => [...area.querySelectorAll(mark)].map((one) => one.getBoundingClientRect());

  foot.value = Math.round(footClearance(box, rects(SCREEN_FOOT)));
  head.value = Math.round(headClearance(box, rects(SCREEN_HEAD)));
}

// The bars at a screen's head and foot come with the screen, and the foot's grows with what is typed into it, so while
// the player stands it reads them again every half second.
const BARS_READ_MS = 500;
let barsTimer: ReturnType<typeof setInterval> | null = null;

if (import.meta.client) {
  watch(
    () => shown.value !== null,
    (standing) => {
      if (barsTimer !== null) clearInterval(barsTimer);

      barsTimer = standing ? setInterval(measureBars, BARS_READ_MS) : null;
    },
    { immediate: true }
  );

  onScopeDispose(() => {
    if (barsTimer !== null) clearInterval(barsTimer);
  });
}

const highest = computed(() => `calc(max(var(--ui-header-height), ${head.value}px) + 0.5rem)`);

function restingTop(top: number | null): string {
  const lowest = `calc(100% - ${height.value}px - var(--bmo-gutter) - ${foot.value}px)`;

  return top === null ? `max(${highest.value}, ${lowest})` : `clamp(${highest.value}, ${top}px, ${lowest})`;
}

// The left of a player `along` the way of the top or bottom edge, between the two gutters; its width is that of the
// frame's `w-72` under its `max-w`.
function restingLeft(along: number): string {
  const width = "min(18rem, 100% - 2 * var(--bmo-gutter))";

  return `calc(var(--bmo-gutter) + ${along} * (100% - 2 * var(--bmo-gutter) - ${width}))`;
}

const placed = computed(() => {
  if (dragAt.value !== null) {
    return { left: `${dragAt.value.left}px`, top: `${dragAt.value.top}px` };
  }

  const at = position.value;

  if (at.side === "left" || at.side === "right") {
    return { [at.side]: "var(--bmo-gutter)", top: restingTop(at.top) };
  }

  return { left: restingLeft(at.along), top: at.side === "top" ? highest.value : restingTop(null) };
});

// The edges it may be dragged between, read off the panel it stands in as the drag begins: the
// gutter, and the highest and lowest its resting rule lets it stand.
function boundsOf(element: HTMLElement): DragBounds {
  const panel = element.offsetParent as HTMLElement;
  const width = element.offsetWidth;
  const { left, top } = element.style;

  element.style.left = "var(--bmo-gutter)";
  const gutter = element.offsetLeft;

  element.style.left = left;

  element.style.top = restingTop(0);
  const minTop = element.offsetTop;

  element.style.top = restingTop(panel.clientHeight);
  const maxTop = element.offsetTop;

  element.style.top = top;

  return { minLeft: gutter, maxLeft: panel.clientWidth - width - gutter, minTop, maxTop };
}

// It is dragged like a picture-in-picture window through the shared layer's floating-drag module: a press until it
// has travelled past the slop, a drag from then on, and let go it settles on the edge nearest to where it was let go,
// glides there and is kept; the press it began as is not passed on to what it started on.
const drag = useFloatingDrag({
  element: () => player.value,
  begin: () => {
    const element = player.value;

    if (element === null) return null;

    height.value = element.offsetHeight;

    return { from: { left: element.offsetLeft, top: element.offsetTop }, bounds: boundsOf(element) };
  },
  move: (at) => {
    dragAt.value = at;
  },
  settle: (at, bounds) => {
    keep(settledPosition(at, bounds));
    dragAt.value = null;
  }
});
</script>

<style scoped>
/* It comes out of its own middle, past its size and back, and goes back into it; the size alone
   shows it coming and going, so nothing fades. Its swell with the sound is the frame's surface
   alone, so the presses keep their size and place while it plays. */
[data-briefing-popup] {
  transform-origin: center;
}

.bmo-briefing-enter-active {
  animation: bmo-briefing-in 460ms both;
}

.bmo-briefing-leave-active {
  animation: bmo-briefing-out 220ms both;
}

@keyframes bmo-briefing-in {
  0% {
    transform: scale(0);
    animation-timing-function: cubic-bezier(0.2, 0.7, 0.4, 1);
  }

  50% {
    transform: scale(1.12);
    animation-timing-function: ease-in-out;
  }

  72% {
    transform: scale(0.95);
    animation-timing-function: ease-in-out;
  }

  88% {
    transform: scale(1.02);
    animation-timing-function: ease-in-out;
  }

  100% {
    transform: scale(1);
  }
}

@keyframes bmo-briefing-out {
  0% {
    transform: scale(1);
    animation-timing-function: ease-out;
  }

  30% {
    transform: scale(1.06);
    animation-timing-function: cubic-bezier(0.5, 0, 0.8, 0.3);
  }

  100% {
    transform: scale(0);
  }
}

@media (prefers-reduced-motion: reduce) {
  .bmo-briefing-enter-active,
  .bmo-briefing-leave-active {
    animation: none;
  }
}
</style>
