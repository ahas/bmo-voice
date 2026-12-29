// How the names a voice says are read aloud: the voice name table, listed and changed (docs/voice-plan.md, 「How
// names are said」).
//
// A row is a spelling and what a line of each language says in its place, by the language's code. A row's reading
// stands over what a language pack or file names for the spelling (docs/languages.md); an empty one leaves the
// spelling as written in that language. Setting a spelling replaces the readings it had.
//
//   bun scripts/voice-names.ts
//   bun scripts/voice-names.ts --set <spelling> <language>=<reading>...
//   bun scripts/voice-names.ts --remove <spelling>

import { nowSeconds, store } from "./lib/store";

const args = process.argv.slice(2);
const usage = "usage: bun scripts/voice-names.ts [--set <spelling> <language>=<reading>... | --remove <spelling>]";

function refuse(why: string): never {
  console.error(`voice-names: ${why}`);
  process.exit(1);
}

// One `<language>=<reading>` argument. A Korean reading with a roman letter would leave the stretch holding the very
// word it was meant to settle, and an English reading with Hangul would turn an English sentence into a Korean one.
function reading(argument: string): [string, string] {
  const at = argument.indexOf("=");
  const language = argument.slice(0, at).trim();
  const said = argument.slice(at + 1).trim();

  if (at < 0 || !/^[a-z]{2,3}$/.test(language)) {
    refuse(usage);
  }

  if (language === "ko" && /[A-Za-z]/.test(said)) {
    refuse(`a Korean reading is written without roman letters: ${said}`);
  }

  if (language === "en" && /\p{Script=Hangul}/u.test(said)) {
    refuse(`an English reading is written without Hangul: ${said}`);
  }

  return [language, said];
}

const verb = args[0];

if (verb === "--set") {
  const written = args[1]?.trim() || refuse(usage);
  const readings = Object.fromEntries(args.slice(2).map(reading));

  if (Object.values(readings).every((said) => said === "")) {
    refuse("a name with no reading in any language is taken off with --remove");
  }

  await store().setVoiceName({ written, readings }, nowSeconds());
} else if (verb === "--remove") {
  const written = args[1] ?? refuse(usage);

  if (!await store().removeVoiceName(written)) {
    refuse(`the table holds no name spelt ${written}`);
  }
} else if (verb !== undefined) {
  refuse(usage);
}

for (const name of await store().voiceNames()) {
  const said = Object.entries(name.readings).map(([language, reading]) => `${language} ${reading || "(as written)"}`);

  console.log(`voice-names: ${[name.written, ...said].join(" · ")}`);
}

process.exit(0);
