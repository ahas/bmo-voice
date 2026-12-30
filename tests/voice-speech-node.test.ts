// The speech server on the voice nodes, as `scripts/voice-speech.ts` builds, feeds, places and asks it (docs/voice-plan.md,
// 「The speech server」): the script runs against a stand-in machines service and hub whose commands run by bash in each
// node's home, where only the node's curl has a road to the address the settings name.

import { Database } from "bun:sqlite";
import { afterEach, beforeEach, expect, test } from "bun:test";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";

import { environment, placeWeights, speechDigest } from "../scripts/lib/speech-environment";

import type { NodeShell } from "../scripts/lib/node-shell";

const script = join(import.meta.dir, "../scripts/voice-speech.ts");
// Nothing on this machine listens here.
const address = "127.0.0.1:1";
const nodes = ["n1", "n2"];

let scratch: string;
let hub: ReturnType<typeof Bun.serve>;
let running: ReturnType<typeof Bun.spawn> | null = null;

const home = (node: string): string => join(scratch, "nodes", node);

function write(path: string, text: string, mode = 0o600): void {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, text);
  chmodSync(path, mode);
}

const read = (path: string): string => (existsSync(path) ? readFileSync(path, "utf8") : "");

const events = (...sent: [string, object][]): Response =>
  new Response(sent.map(([event, data]) => `event: ${event}\ndata: ${JSON.stringify(data)}\n\n`).join(""));

const chunk = (bytes: ArrayBuffer): object => ({ chunk: { base64: Buffer.from(bytes).toString("base64") } });

async function exec(request: Request, node: string): Promise<Response> {
  const { command, env } = (await request.json()) as { command: string; env: Record<string, string> };
  const ran = Bun.spawn(["bash", "-c", command], {
    env: { ...env, HOME: home(node), XDG_RUNTIME_DIR: join(home(node), "run"), PATH: `${join(home(node), "bin")}:${process.env.PATH}` },
    stdout: "pipe",
    stderr: "pipe",
  });
  const [stdout, stderr, code] = await Promise.all([new Response(ran.stdout).arrayBuffer(), new Response(ran.stderr).arrayBuffer(), ran.exited]);

  return events(["stdout", chunk(stdout)], ["stderr", chunk(stderr)], ["exit", { code }]);
}

const voicesOn = (node: string): string[] => readdirSync(join(home(node), "bmo-voice/speech-voices")).filter((name) => !name.startsWith(".")).sort();

// What the receiver's `GET /live-talks` says, an answer a question, the last one kept; no talk where a case names
// none. A number is the rooms a talk stands in, a response the answer itself.
const talks: (number | Response)[] = [];

function liveTalks(request: Request): Response {
  if (request.headers.get("authorization") !== "Bearer key-voice") {
    return new Response("", { status: 401 });
  }

  const said = (talks.length > 1 ? talks.shift() : talks[0]) ?? 0;

  return typeof said === "number" ? Response.json({ rooms: said }) : said.clone();
}

// A node's speech server, which knows the token as the node's own copy holds it and keeps its card policy in
// `banned`: the card routes read and set it, and a ban is answered as the emptying the server makes before it.
const banned = new Set<string>();
// What the card route says of the reader, an answer a question, the last one kept; "prepared" where a case names none.
const reader: string[] = [];

async function speech(request: Request, node: string, path: string): Promise<Response> {
  const token = read(join(home(node), ".config/bmo-voice/speech.token")).trim();

  if (request.headers.get("authorization") !== `Bearer ${token}`) {
    return new Response("", { status: 401 });
  }

  if (path === "/v1/card") {
    if (request.method === "POST") {
      const asked = (await request.json()) as { use?: unknown };

      if (asked.use === true) {
        banned.delete(node);
      } else if (asked.use !== false) {
        return new Response("", { status: 400 });
      } else {
        banned.add(node);
      }
    }

    return Response.json({ use: !banned.has(node), reader: (reader.length > 1 ? reader.shift() : reader[0]) ?? "prepared" });
  }

  return Response.json(path === "/v1/models" ? { data: [{ id: "supertonic-rvc" }] } : { voices: voicesOn(node) });
}

// The `slot` command as the scripts run it: the address of whoever keeps the machines, or the code for an empty slot.
function machinesFilledBy(address: string | null): void {
  const answer = address === null ? "exit 3" : `echo "${address}"`;

  write(join(scratch, "home/.local/share/bmo-app/deploy/bin/bmo-app-declare"), `#!/bin/sh\n${answer}\n`, 0o755);
}

function settingsNaming(receiver: string | null): void {
  write(join(scratch, "settings.toml"), [
    `database = "sqlite://${join(scratch, "voice.db")}"`,
    `data_root = "${join(scratch, "data")}"`,
    ...(receiver === null ? [] : ["[units.receiver]", `address = "${receiver}"`]),
    "[speech_server]",
    `address = "http://${address}"`,
    "",
  ].join("\n"));
}

// A node's home with the stand-ins for what its commands run, its environment built where `built`.
function makeNode(node: string, built: boolean): void {
  const at = home(node);

  write(join(at, "bin/curl"), `#!/bin/bash\nexec ${Bun.which("curl")} "\${@/${address}/127.0.0.1:${hub.port}/at/${node}}"\n`, 0o755);
  write(join(at, "bin/systemctl"), [
    "#!/bin/sh",
    'echo "$*" >> "$HOME/systemctl.log"',
    'case "$*" in',
    '  *daemon-reload*) if grep -Pzq "\\[Unit\\]\\nRefuseManualStop=no\\n" "$XDG_RUNTIME_DIR/systemd/user/bmo-voice-speech.service.d/allow-stop.conf" 2>/dev/null; then touch "$HOME/stop-allowed"; else rm -f "$HOME/stop-allowed"; fi;;',
    '  *ActiveState*--value*) cat "$HOME/unit-state" 2>/dev/null || echo inactive;;',
    '  "--user restart bmo-voice-speech.service") [ -f "$HOME/stop-allowed" ] || exit 4; echo active > "$HOME/unit-state";;',
    '  "--user stop bmo-voice-speech.service") [ -f "$HOME/stop-allowed" ] || exit 4; echo inactive > "$HOME/unit-state";;',
    '  *"--now bmo-voice-speech.service") case "$*" in *disable*) exit 4;; *) echo active > "$HOME/unit-state";; esac;;',
    '  "--user start bmo-voice-speech.service") echo active > "$HOME/unit-state";;',
    "esac",
    "",
  ].join("\n"), 0o755);
  write(join(at, "bin/systemd-cat"), `#!/bin/sh\ncat >> "$HOME/journal.log"\n`, 0o755);
  write(join(at, "bin/git"), `#!/bin/sh\n[ "$1" = clone ] && mkdir -p "$4/.git"\nexit 0\n`, 0o755);
  write(join(at, ".local/bin/uv"), `#!/bin/sh\necho "$*" >> "$HOME/uv.log"\n[ "$1" = pip ] && echo "$UV_HTTP_TIMEOUT $UV_HTTP_RETRIES" > "$HOME/uv-pip.env"\n{ [ "$1" = venv ] || [ "$1" = sync ]; } && mkdir -p .venv/bin && printf '#!/bin/sh\\n' > .venv/bin/python && chmod 755 .venv/bin/python\nexit 0\n`, 0o755);

  // Every weight file is answered as the pinned one, so none is carried.
  const pinned = environment.reader.weights.file.map((file) => `  */${file.name}) echo "${file.sha256}  $1";;`);
  write(join(at, "bin/sha256sum"), `#!/bin/sh\ncase "$1" in\n${pinned.join("\n")}\nesac\n`, 0o755);

  if (built) {
    write(join(at, "bmo-voice/applio/.venv/bin/python"), "#!/bin/sh\n", 0o755);
    write(join(at, "bmo-voice/speech-setup.code"), "0\n");
    write(join(at, "bmo-voice/speech-environment"), `${speechDigest()}\n`);
  }
}

function listed(names: string[]): void {
  const database = new Database(join(scratch, "voice.db"));

  database.run("CREATE TABLE IF NOT EXISTS voice_nodes (name text PRIMARY KEY, position integer NOT NULL, added_at integer NOT NULL)");
  database.run("DELETE FROM voice_nodes");
  names.forEach((name, at) => database.run("INSERT INTO voice_nodes VALUES (?, ?, 0)", [name, at]));
  database.close();
}

function voiceAt(folder: string, more = ""): void {
  write(join(folder, "voice.toml"), `engine = "supertonic-rvc"\n${more}`);
  write(join(folder, "model.pth"), "weights");
  write(join(folder, "model.index"), "index");
}

async function run(...args: string[]): Promise<{ code: number; stdout: string; stderr: string }> {
  const ran = Bun.spawn([process.execPath, script, ...args], {
    env: { ...process.env, HOME: join(scratch, "home"), BMO_VOICE_SETTINGS: join(scratch, "settings.toml"), HF_HUB_CACHE: join(scratch, "cache"), BMO_VOICE_READER_ASK_MS: "10" },
    stdout: "pipe",
    stderr: "pipe",
  });
  running = ran;
  const [stdout, stderr, code] = await Promise.all([new Response(ran.stdout).text(), new Response(ran.stderr).text(), ran.exited]);

  return { code, stdout, stderr };
}

// An adapter verb's answer, the last line it wrote.
async function answered(...args: string[]): Promise<Record<string, unknown>> {
  return JSON.parse((await run("adapter", ...args)).stdout.trim().split("\n").at(-1) as string) as Record<string, unknown>;
}

beforeEach(() => {
  scratch = mkdtempSync(join(tmpdir(), "voice-speech-node-"));
  banned.clear();
  reader.length = 0;
  talks.length = 0;
  hub = Bun.serve({
    hostname: "127.0.0.1",
    port: 0,
    async fetch(request) {
      const url = new URL(request.url);
      const target = /^\/nodes\/([^/]+)\/target$/.exec(url.pathname)?.[1];
      const asked = /^\/at\/([^/]+)(\/.*)$/.exec(url.pathname);
      const node = url.searchParams.get("agent") ?? "";

      if (target !== undefined && nodes.includes(target)) {
        return Response.json({ kind: "hub", hubAddress: hub.url.origin, hubTokenFile: join(scratch, "hub.env"), agentName: target, role: "voice" });
      }
      if (url.pathname === "/live-talks") return liveTalks(request);
      if (url.pathname === "/exec") return await exec(request, node);
      if (url.pathname === "/download") {
        return events(["chunk", chunk(await Bun.file(url.searchParams.get("path") as string).arrayBuffer())], ["completed", {}]);
      }
      if (url.pathname === "/upload") {
        writeFileSync(url.searchParams.get("path") as string, new Uint8Array(await request.arrayBuffer()));

        return events(["completed", {}]);
      }

      return asked === null ? new Response("", { status: 404 }) : await speech(request, asked[1] as string, asked[2] as string);
    },
  });

  write(join(scratch, "data/env/identity/voice.token"), "key-voice\n", 0o600);
  machinesFilledBy(hub.url.origin);
  write(join(scratch, "hub.env"), "JAKE_CONTROL_TOKEN=hub-token\n");
  settingsNaming(hub.url.origin);
  voiceAt(join(scratch, "data/voice/speech-voices/kept"));
  listed(nodes);
});

afterEach(async () => {
  running?.kill();
  await running?.exited;
  await hub.stop(true);
  rmSync(scratch, { recursive: true, force: true });
});

test("a sync builds a node whose setup never ended well, lays the data root's voices on every node and stops the retired server", async () => {
  makeNode("n1", true);
  makeNode("n2", false);
  write(join(home("n2"), "bmo-voice/applio/.venv/bin/python"), "#!/bin/sh\n", 0o755);
  write(join(home("n2"), "bmo-voice/speech-setup.code"), "1\n");
  write(join(home("n1"), "bmo-voice/speech-voices/gone/model.pth"), "old");
  write(join(home("n1"), ".config/systemd/user/bmo-voice-server.service"), "[Unit]\n");

  const synced = await run("sync");

  expect(synced.stderr).toBe("");
  expect(synced.code).toBe(0);
  expect(synced.stdout).not.toContain("n1: building");
  expect(synced.stdout).toContain("n2: building");
  expect(read(join(home("n2"), "uv-pip.env"))).toBe("600 8\n");

  for (const node of nodes) {
    expect(voicesOn(node)).toEqual(["kept"]);
    expect(read(join(home(node), "bmo-voice/speech-voices/kept/model.pth"))).toBe("weights");
    expect(read(join(home(node), "systemctl.log"))).toContain("restart bmo-voice-speech.service");
  }

  expect(read(join(home("n1"), "systemctl.log"))).toContain("disable --quiet --now bmo-voice-server.service");
  expect(read(join(home("n2"), "systemctl.log"))).not.toContain("bmo-voice-server.service");
  expect(existsSync(join(home("n1"), ".config/systemd/user/bmo-voice-server.service"))).toBe(true);

  const again = await run("sync", "--node", "n1");

  expect(again.stdout).toContain("n1: the node already holds what a push would bring");
});

test("a sync builds again a node whose environment has no digest or another one, and then leaves it alone", async () => {
  makeNode("n1", true);
  makeNode("n2", true);
  await run("push");
  rmSync(join(home("n1"), "bmo-voice/speech-environment"));
  write(join(home("n2"), "bmo-voice/speech-environment"), "another\n");

  const synced = await run("sync");

  expect(synced.stderr).toBe("");

  for (const node of nodes) {
    expect(synced.stdout).toContain(`${node}: building`);
    expect(synced.stdout).toContain(`${node}: pushed and restarted`);

    const installs = read(join(home(node), "uv.log")).split("\n").filter((line) => line.startsWith("pip "));

    expect(installs).toHaveLength(3);
    expect(installs[0]).toContain(" -r ");
    expect(installs[1]).toBe("pip uninstall --python .venv/bin/python onnxruntime");
    expect(installs[2]).toBe(`pip install --python .venv/bin/python --reinstall-package onnxruntime-gpu onnxruntime-gpu==${environment.supertonic.onnxruntime_gpu}`);
  }

  const again = await run("sync");

  expect(again.stdout).not.toContain("building");

  for (const node of nodes) {
    expect(again.stdout).toContain(`${node}: the node already holds what a push would bring`);
  }
});

test("a sync stops the retired server on a node whose build fails, and still brings the others up to date", async () => {
  makeNode("n1", false);
  makeNode("n2", true);
  write(join(home("n1"), ".local/bin/uv"), "#!/bin/sh\n[ \"$1\" = pip ] && exit 2\nexit 0\n", 0o755);
  write(join(home("n1"), ".config/systemd/user/bmo-voice-server.service"), "[Unit]\n");

  const synced = await run("sync");

  expect(synced.code).toBe(1);
  expect(synced.stderr).toContain("n1 did not finish");
  expect(read(join(home("n1"), "systemctl.log"))).toContain("disable --quiet --now bmo-voice-server.service");
  expect(voicesOn("n2")).toEqual(["kept"]);
});

test("an install is kept in the data root and confirmed on every node", async () => {
  nodes.forEach((node) => makeNode(node, true));
  const from = join(scratch, "a voice");
  voiceAt(from);

  const installed = await run("install", "added", "--from", from);

  expect(installed.stderr).toBe("");
  expect(readdirSync(join(scratch, "data/voice/speech-voices")).sort()).toEqual(["added", "kept"]);

  for (const node of nodes) {
    expect(installed.stdout).toContain(`${node}: added is installed and the server lists it`);
  }

  expect((await run("voices", "--node", "n2")).stdout).toBe("voice-speech: n2: added, kept\n");
});

test("a lay of a changed voice alone replaces the node's voices and restarts nothing", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  await run("push");
  const log = join(home("n1"), "systemctl.log");
  const before = read(log);
  voiceAt(join(scratch, "data/voice/speech-voices/added"));

  const laid = await run("lay");

  expect(laid.stderr).toBe("");
  expect(voicesOn("n1")).toEqual(["added", "kept"]);
  expect(read(log)).toBe(before);
  expect((await run("lay")).stdout).toContain("n1: the node already holds what a push would bring");
});

test("an export writes a reading voice as a repository carries it, leaving its source and license to the maker", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  // The node's interpreter stood in for: the adapter it is handed is what it makes.
  write(join(home("n1"), "bmo-voice/applio/.venv/bin/python"), '#!/bin/sh\ncp "$2" "$3"\n', 0o755);
  const folder = join(scratch, "data/voice/speech-voices/read");
  voiceAt(folder, 'language = "ko"\n[reading]\nreference_words = "words"\n');
  write(join(folder, "reference.wav"), "clip");
  write(join(folder, "lora.pt"), "adapter");
  const to = join(scratch, "made");

  const exported = await run("export", "read", "--to", to);

  expect(exported.stderr).toBe("");
  const draft = Bun.TOML.parse(read(join(to, "voice.toml")));
  const file = (name: string, text: string) => ({ name, path: name, sha256: createHash("sha256").update(text).digest("hex"), bytes: text.length });
  expect(draft).toEqual({
    voice: { name: "read", title: "read", description: "", speaks: "ko", source: "", license: "" },
    reading: { reference_words: "words" },
    file: [file("reference.wav", "clip"), file("adapter.safetensors", "adapter")],
  });
  expect(read(join(to, "adapter.safetensors"))).toBe("adapter");
  expect(readdirSync(join(home("n1"), "bmo-voice")).filter((name) => name.startsWith("export."))).toEqual([]);
  expect((await run("export", "read", "--to", to)).stderr).toContain("is already there");
});

const reading = "[reading]\n";
const uvLines = (node: string): string[] => read(join(home(node), "uv.log")).split("\n").filter((line) => line !== "");

test("a sync builds the reader's environment only while a voice reads, leaving Applio's as it stands", async () => {
  makeNode("n1", true);
  await run("sync", "--node", "n1");

  expect(uvLines("n1")).toEqual([]);
  expect(existsSync(join(home("n1"), "bmo-voice/reader-environment"))).toBe(false);

  voiceAt(join(scratch, "data/voice/speech-voices/reader"), reading);

  const synced = await run("sync", "--node", "n1");

  expect(synced.stderr).toBe("");
  expect(uvLines("n1")).toEqual([
    `sync --frozen --python ${environment.reader.python} --extra ${environment.reader.extra} --no-install-package pyaudio`,
    `pip install --python .venv/bin/python --no-deps torchao==${environment.reader.torchao}`,
  ]);
  expect(synced.stdout).toContain("n1: pushed and restarted");
  const again = await run("sync", "--node", "n1");

  expect(again.stdout).toContain("n1: the node already holds what a push would bring");
});

test("an install of a reading voice needs its clip, sets the node up and lays the clip and the adapter there", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  const from = join(scratch, "read voice");
  voiceAt(from, reading);
  write(join(from, "lora.pt"), "adapter");

  const refused = await run("install", "kept", "--from", from);

  expect(refused.code).toBe(1);
  expect(refused.stderr).toContain("holds no reference.wav");
  expect(read(join(scratch, "data/voice/speech-voices/kept/voice.toml"))).not.toContain("[reading]");

  write(join(from, "reference.wav"), "clip");

  const installed = await run("install", "kept", "--from", from);

  expect(installed.stderr).toBe("");
  expect(installed.stdout.indexOf("n1: the reader of fish-speech")).toBeGreaterThan(-1);
  expect(installed.stdout.indexOf("n1: the reader of fish-speech")).toBeLessThan(installed.stdout.indexOf("n1: pushed and restarted"));
  expect(read(join(home("n1"), "bmo-voice/speech-voices/kept/reference.wav"))).toBe("clip");
  expect(read(join(home("n1"), "bmo-voice/speech-voices/kept/lora.pt"))).toBe("adapter");
});

test("an install of a voice the reader alone speaks takes its clip and table, with an adapter or without", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  const from = join(scratch, "read alone");
  const held = (name: string) => readdirSync(join(home("n1"), "bmo-voice/speech-voices", name)).sort();
  write(join(from, "voice.toml"), `engine = "s2-pro"\n${reading}`);

  const refused = await run("install", "alone", "--from", from);

  expect(refused.code).toBe(1);
  expect(refused.stderr).toContain("holds no reference.wav");
  expect(readdirSync(join(scratch, "data/voice/speech-voices"))).toEqual(["kept"]);

  write(join(from, "reference.wav"), "clip");

  expect((await run("install", "plain", "--from", from)).stderr).toBe("");
  expect(held("plain")).toEqual(["reference.wav", "voice.toml"]);

  write(join(from, "adapter.safetensors"), "adapter");

  expect((await run("install", "adapted", "--from", from)).stderr).toBe("");
  expect(held("adapted")).toEqual(["adapter.safetensors", "reference.wav", "voice.toml"]);

  const to = join(scratch, "exported");

  expect((await run("export", "adapted", "--to", to)).stderr).toBe("");
  expect(read(join(to, "adapter.safetensors"))).toBe("adapter");

  write(join(from, "voice.toml"), `engine = "another"\n${reading}`);

  expect((await run("install", "other", "--from", from)).stderr).toContain("does not name the engine");
});

test("a push tells the unit how many voices to keep ready and which to return to, and refuses a number below 1", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  const unit = () => read(join(home("n1"), ".config/systemd/user/bmo-voice-speech.service"));
  const file = join(scratch, "settings.toml");
  const plain = read(file);

  expect((await run("push")).code).toBe(0);
  expect(unit()).toContain("--voices-ready 2 --default-voice-after 20\n");

  writeFileSync(file, `${plain}voices_ready = 3\ndefault_voice = 'a "quiet" 100% $voice'\ndefault_voice_after_seconds = 45\n`);

  expect((await run("push")).code).toBe(0);
  expect(unit()).toContain('--voices-ready 3 "--default-voice=a \\"quiet\\" 100%% $$voice" --default-voice-after 45\n');

  for (const name of ["voices_ready", "default_voice_after_seconds"]) {
    writeFileSync(file, `${plain}${name} = 0\n`);

    const refused = await run("push");

    expect(refused.code).toBe(1);
    expect(refused.stderr).toContain(`[speech_server].${name} must be a whole number of 1 or more`);
  }
});

test("the reader's weights are carried only where the node's copy is missing or another one", async () => {
  const node = home("n1");
  const snapshot = join(scratch, "snapshot");
  const sent: string[] = [];
  const shell: NodeShell = {
    async run(command) {
      const ran = Bun.spawn(["bash", "-c", command], { env: { HOME: node, PATH: process.env.PATH }, stdout: "pipe", stderr: "pipe" });
      const [stdout, stderr, code] = await Promise.all([new Response(ran.stdout).text(), new Response(ran.stderr).text(), ran.exited]);

      return { code, stdout, stderr };
    },
    async put(path, bytes) {
      sent.push(path);
      writeFileSync(path, bytes);
    },
    get: () => Promise.reject(new Error("nothing is read back")),
  };
  const files = ["same", "differs", "missing"].map((name) => {
    write(join(snapshot, name), `${name} weights`);

    return { name, bytes: `${name} weights`.length, sha256: createHash("sha256").update(`${name} weights`).digest("hex") };
  });
  write(join(node, "bmo-voice/s2-pro/same"), "same weights");
  write(join(node, "bmo-voice/s2-pro/differs"), "older weights");

  await placeWeights(shell, files, snapshot, () => {});

  expect(sent.map((path) => path.split("/").at(-1))).toEqual(["differs.0000", "missing.0000"]);
  expect(read(join(node, "bmo-voice/s2-pro/differs"))).toBe("differs weights");
  expect(read(join(node, "bmo-voice/s2-pro/missing"))).toBe("missing weights");

  write(join(snapshot, "missing"), "another file");
  rmSync(join(node, "bmo-voice/s2-pro/missing"));

  await expect(placeWeights(shell, files, snapshot, () => {})).rejects.toThrow("is missing or is not the file");
});

test("a node out of reach fails the verb, and the others are still asked", async () => {
  makeNode("n1", true);
  await run("push", "--node", "n1");
  listed(["n1", "away"]);

  const health = await run("health");

  expect(health.code).toBe(1);
  expect(health.stdout).toContain('n1: {"models":["supertonic-rvc"],"voices":["kept"]}');
  expect(health.stderr).toContain("away did not finish");
});

test("a push lays each of the server's files on the node", async () => {
  makeNode("n1", true);

  expect((await run("push", "--node", "n1")).code).toBe(0);
  expect(read(join(home("n1"), "bmo-voice/voice-speech.py"))).toBe(readFileSync(join(import.meta.dir, "../synth/voice-speech.py"), "utf8"));
  expect(read(join(home("n1"), "bmo-voice/card_turn.py"))).toBe(readFileSync(join(import.meta.dir, "../synth/card_turn.py"), "utf8"));
  expect(read(join(home("n1"), "bmo-voice/level.py"))).toBe(readFileSync(join(import.meta.dir, "../synth/level.py"), "utf8"));
  expect(read(join(home("n1"), "bmo-voice/intonation.py"))).toBe(readFileSync(join(import.meta.dir, "../synth/intonation.py"), "utf8"));
  for (const name of ["narrator.py", "voice-reader.py", "reading.py", "effect.py",
    "stray.py", "pace.py", "aligner.py", "voice-aligner.py",
  ]) {
    expect(read(join(home("n1"), "bmo-voice", name))).toBe(readFileSync(join(import.meta.dir, "../synth", name), "utf8"));
  }


  const again = await run("sync", "--node", "n1");

  expect(again.stdout).toContain("n1: the node already holds what a push would bring");
});

test("the adapter's stop bans the card and leaves the unit standing, and start and install allow it back", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  await run("push", "--node", "n1");
  const log = join(home("n1"), "systemctl.log");

  expect(await answered("stop", "--node", "n1")).toMatchObject({ ok: true, state: "stopped" });
  expect(read(log).split("\n")).not.toContain("--user stop bmo-voice-speech.service");
  expect(await answered("health", "--node", "n1")).toMatchObject({ ok: true, state: "stopped", detail: "the card is banned; the server speaks on the processor" });

  expect(await answered("start", "--node", "n1")).toMatchObject({ ok: true, state: "running" });
  expect(read(log).split("\n")).toContain("--user start bmo-voice-speech.service");
  expect(await answered("health", "--node", "n1")).toMatchObject({ ok: true, state: "running", detail: '{"models":["supertonic-rvc"],"voices":["kept"]}' });

  await answered("stop", "--node", "n1");
  expect(await answered("install", "--node", "n1", "--placed", "n1")).toMatchObject({ ok: true, state: "running" });
  expect(await answered("health", "--node", "n1")).toMatchObject({ ok: true, state: "running" });
});

test("the adapter starts a node placed again, answers its health and takes it off the list", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  await run("push", "--node", "n1");

  expect(await answered("install", "--node", "n1", "--placed", "n1")).toMatchObject({ ok: true, state: "running" });
  expect(read(join(home("n1"), "systemctl.log"))).toContain("enable --quiet --now bmo-voice-speech.service");
  expect(await answered("health", "--node", "n1")).toMatchObject({ ok: true, state: "running", detail: '{"models":["supertonic-rvc"],"voices":["kept"]}' });
  expect(await answered("uninstall", "--node", "n1", "--placed", "")).toMatchObject({ ok: true, state: "stopped" });
  expect(read(join(home("n1"), "systemctl.log"))).toContain("--user stop bmo-voice-speech.service\n");
  expect(read(join(home("n1"), "systemctl.log"))).toContain("--user disable bmo-voice-speech.service");
  expect(await answered("placed")).toMatchObject({ ok: true, nodes: [] });
  expect(await answered("health", "--node", "n1")).toMatchObject({ ok: true, state: "absent" });
});

test("with nothing keeping machines a sync does nothing and says nothing", async () => {
  makeNode("n1", true);
  machinesFilledBy(null);

  const synced = await run("sync");

  expect([synced.code, synced.stdout, synced.stderr]).toEqual([0, "", ""]);
  expect(existsSync(join(home("n1"), "systemctl.log"))).toBe(false);
});

test("a sync ends only once the server's reader stands", async () => {
  makeNode("n1", true);
  reader.push("preparing", "preparing", "prepared");

  const synced = await run("sync", "--node", "n1");

  expect(synced.stderr).toBe("");
  expect(synced.code).toBe(0);
  expect(reader).toEqual(["prepared"]);
});

test("a sync fails a node whose reader failed to load, its push stamped all the same", async () => {
  makeNode("n1", true);
  reader.push("failed");

  const synced = await run("sync", "--node", "n1");

  expect(synced.code).toBe(1);
  expect(synced.stderr).toContain("n1: the reader failed to load");
  expect(existsSync(join(home("n1"), "bmo-voice/speech-pushed"))).toBe(true);
});

test("a lay told not to wait ends without asking where the reader stands", async () => {
  makeNode("n1", true);
  reader.push("failed");

  const laid = await run("lay", "--node", "n1", "--no-wait");

  expect(laid.stderr).toBe("");
  expect(laid.code).toBe(0);
});

const cuts = (node: string): string[] => read(join(home(node), "systemctl.log")).split("\n").filter((line) => /^--user (restart|stop|disable) /.test(line));

const allowanceLeft = (node: string): boolean[] => [
  existsSync(join(home(node), "run/systemd/user/bmo-voice-speech.service.d/allow-stop.conf")),
  existsSync(join(home(node), "stop-allowed")),
];

// One node whose server runs, pushed while no talk stood; answers the unit commands it had taken by then.
async function serving(): Promise<string[]> {
  makeNode("n1", true);
  listed(["n1"]);
  expect((await run("push")).code).toBe(0);

  return cuts("n1");
}

test("a live talk refuses every way the scripts stop a running server, the node list left as it stood", async () => {
  const before = await serving();
  talks.push(1);

  for (const verb of ["restart", "stop", "push"]) {
    const refused = await run(verb);

    expect(refused.code).toBe(1);
    expect(refused.stderr).toContain("a live talk stands");
    expect(refused.stderr).toContain("--urgent '<why>'");
  }

  expect(await answered("uninstall", "--node", "n1", "--placed", "")).toMatchObject({ ok: false, detail: expect.stringContaining("a live talk stands") });
  expect(await answered("placed")).toMatchObject({ nodes: ["n1"] });
  expect(cuts("n1")).toEqual(before);
});

test("a restart is refused, with why, where whether a talk stands cannot be told", async () => {
  const before = await serving();
  const refusal = async (): Promise<string> => (await run("restart")).stderr;

  talks.push(new Response("", { status: 503 }));
  expect(await refusal()).toContain("the receiver answered 503");
  talks[0] = Response.json({});
  expect(await refusal()).toContain("holds no count of rooms");
  settingsNaming(`http://${address}`);
  expect(await refusal()).toContain("the receiver did not answer");
  settingsNaming(null);
  expect(await refusal()).toContain("the settings name no [units.receiver]");
  expect(cuts("n1")).toEqual(before);
});

test("a talk that opens while a push copies stops the restart, and the next lay pushes", async () => {
  const before = await serving();
  const stamp = join(home("n1"), "bmo-voice/speech-pushed");
  write(stamp, "older\n");
  talks.push(0, 1);

  expect((await run("push")).stderr).toContain("a live talk stands");
  expect(cuts("n1")).toEqual(before);
  expect(read(stamp)).toBe("older\n");

  talks.length = 0;
  expect((await run("lay")).stdout).toContain("n1: pushed and restarted");
});

test("an urgent restart goes ahead over a talk and writes why into the node's journal, and needs a why", async () => {
  const before = await serving();
  talks.push(1);

  for (const why of [[], [""], ["--node"]]) {
    const refused = await run("restart", "--urgent", ...why);

    expect(refused.code).toBe(1);
    expect(refused.stderr).toContain("--urgent takes why");
  }

  expect(cuts("n1")).toEqual(before);

  const urgent = await run("restart", "--urgent", "the card is stuck");

  expect(urgent.stderr).toBe("");
  expect(urgent.stdout).toContain("the card is stuck");
  expect(read(join(home("n1"), "journal.log"))).toContain("the card is stuck");
  expect(cuts("n1")).toEqual([...before, "--user restart bmo-voice-speech.service"]);
});

test("with no talk a restart and a stop go through, and the unit refuses again afterwards", async () => {
  const before = await serving();

  for (const verb of ["restart", "stop"]) {
    const done = await run(verb);

    expect(done.stderr).toBe("");
    expect(done.code).toBe(0);
    expect(allowanceLeft("n1")).toEqual([false, false]);
  }

  expect(cuts("n1")).toEqual([...before, "--user restart bmo-voice-speech.service", "--user stop bmo-voice-speech.service"]);
  expect(read(join(home("n1"), ".config/systemd/user/bmo-voice-speech.service"))).toContain("RefuseManualStop=yes");
});

test("a server that is not running is pushed with nobody to ask", async () => {
  makeNode("n1", true);
  listed(["n1"]);
  settingsNaming(null);

  const pushed = await run("push");

  expect(pushed.stderr).toBe("");
  expect(pushed.code).toBe(0);
});
