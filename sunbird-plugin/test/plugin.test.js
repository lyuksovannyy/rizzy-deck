// Runs the plugin against a made-up Discord: node --test sunbird-plugin/test/plugin.test.js
"use strict";

const assert = require("node:assert/strict");
const fs = require("node:fs");
const path = require("node:path");
const test = require("node:test");
const vm = require("node:vm");

const FILE = path.join(__dirname, "..", "rizzy-deck-passthrough.js");
const SHA = "a".repeat(64);
const [ME, OTHER_ACCOUNT, ANN, BOB] = ["10", "11", "20", "30"];

function discord({ sql = async () => [], hash = SHA, signals = [] } = {}) {
  const listeners = {};
  const calls = [];
  const unload = [];
  const values = {};
  const world = { calls, schema: null, status: { running: true, client: null, error: null, tap: {} } };
  const phoenix = {
    gateway: Object.fromEntries(
      ["ready", "guildCreate", "channelCreate", "channelUpdate", "voiceStateUpdate", ...signals].map((name) => [name, name]),
    ),
    on: (signal, listener) => (listeners[signal] = listener),
    here: () => ({ userId: ME }),
    sleep: (ms) => new Promise((resolve) => setTimeout(resolve, Math.min(ms, 60)).unref?.()),
    log: { info() {}, warn(text) { world.warning = text; }, error(text) { world.warning = text; } },
    stores: { sql },
    onUnload: (run) => unload.push(run),
    onAccountSwitch() {},
    settings: {
      define(schema) {
        world.schema = structuredClone(JSON.parse(JSON.stringify(schema)));
        for (const [key, spec] of Object.entries(schema)) {
          if ("default" in spec && !(key in values)) values[key] = spec.default;
        }
        world.spec = schema;
        return values;
      },
    },
    native: {
      load: async (_url, sha) => (assert.equal(sha, SHA), 1),
      call: (_id, name, text) => {
        calls.push([name, text === "" ? undefined : JSON.parse(text)]);
        return JSON.stringify(name === "rd_call_state" ? { ok: true } : world.status);
      },
    },
  };
  const source = fs.readFileSync(FILE, "utf8").replace("__NATIVE_SHA256__", hash);
  vm.runInNewContext(source, { phoenix, console });
  world.emit = (signal, payload) => listeners[signal](payload);
  world.unload = () => unload.forEach((run) => run());
  world.values = values;
  world.last = (name) => calls.filter((c) => c[0] === name).at(-1)?.[1];
  world.settle = () => new Promise((resolve) => setTimeout(resolve, 100));
  return world;
}

const voice = (user, channel, more = {}) => ({ user_id: user, channel_id: channel, guild_id: "1", ...more });

async function inCall(world) {
  world.emit("ready", {
    user: { id: ME, username: "me" },
    session_id: "s1",
    guilds: [{ id: "1", properties: { name: "Birds" }, channels: [{ id: "5", name: "Nest", type: 2 }] }],
  });
  world.emit("voiceStateUpdate", voice(ANN, "5", { self_stream: true, member: { user: { id: ANN, username: "ann", global_name: "Ann", avatar: "ab" } } }));
  world.emit("voiceStateUpdate", voice(ME, "5", { session_id: "s1", self_mute: true }));
  await world.settle();
}

test("tells the native library about the call", async (t) => {
  const world = discord();
  t.after(world.unload);
  await world.settle();
  assert.deepEqual(world.last("rd_configure"), {
    enabled: true,
    voices: true,
    microphone: true,
    streams: true,
    cameras: true,
    microphone_source: "",
    keep_video_ready: false,
  });
  assert.deepEqual(world.last("rd_call_state"), { call: null, participants: [] });
  await inCall(world);
  const state = world.last("rd_call_state");
  assert.deepEqual(state.call, {
    kind: "server",
    guild_id: "1",
    guild_name: "Birds",
    channel_id: "5",
    channel_name: "Nest",
  });
  assert.deepEqual(state.participants, [
    { user_id: ME, name: "me", avatar: null, is_self: true, muted: true, deafened: false, streaming: false, camera: false },
    { user_id: ANN, name: "Ann", avatar: "ab", is_self: false, muted: false, deafened: false, streaming: true, camera: false },
  ]);

  const before = world.calls.filter((c) => c[0] === "rd_call_state").length;
  world.emit("voiceStateUpdate", voice(BOB, "6"));
  world.emit("voiceStateUpdate", voice(ANN, "5", { self_stream: true }));
  await world.settle();
  assert.equal(world.calls.filter((c) => c[0] === "rd_call_state").length, before, "nothing new about the call");
  world.emit("voiceStateUpdate", voice(ANN, null));
  await world.settle();
  assert.equal(world.last("rd_call_state").participants.length, 1);
  world.emit("voiceStateUpdate", voice(ME, null));
  await world.settle();
  assert.equal(world.last("rd_call_state").call, null);
});

test("follows the account and the device that is in the call", async (t) => {
  const world = discord();
  t.after(world.unload);
  await inCall(world);
  // The same account answers on the phone instead.
  world.emit("voiceStateUpdate", voice(ME, "5", { session_id: "phone" }));
  await world.settle();
  assert.equal(world.last("rd_call_state").call, null);
  world.emit("ready", { user: { id: OTHER_ACCOUNT, username: "alt" }, session_id: "s2" });
  world.emit("voiceStateUpdate", voice(OTHER_ACCOUNT, "5", { session_id: "s2" }));
  await world.settle();
  const people = world.last("rd_call_state").participants;
  assert.equal(people.find((p) => p.is_self).user_id, OTHER_ACCOUNT);
});

test("names direct calls and looks up unknown people", async (t) => {
  const asked = [];
  const sql = async (query, ...ids) => {
    if (!query.includes("FROM users")) return [];
    asked.push(...ids);
    return [{ id: BOB, username: "bob", global_name: null, avatar: "cd" }];
  };
  const world = discord({ sql });
  t.after(world.unload);
  await world.settle();
  world.emit("ready", {
    user: { id: ME, username: "me" },
    session_id: "s1",
    private_channels: [
      { id: "7", type: 1, recipients: [{ id: ANN, username: "ann" }] },
      { id: "8", type: 3, recipients: [{ id: ANN, username: "ann" }, { id: BOB }] },
    ],
  });
  world.emit("voiceStateUpdate", { user_id: ME, channel_id: "7", session_id: "s1" });
  await world.settle();
  let { call } = world.last("rd_call_state");
  assert.deepEqual([call.kind, call.guild_id, call.guild_name, call.channel_name], ["dm", null, "", "ann"]);
  world.emit("voiceStateUpdate", { user_id: ME, channel_id: "8", session_id: "s1" });
  world.emit("voiceStateUpdate", { user_id: BOB, channel_id: "8" });
  await world.settle();
  await world.settle();
  const state = world.last("rd_call_state");
  assert.equal(state.call.kind, "dm_group");
  assert.ok(asked.includes(BOB.padStart(20, "0")));
  assert.deepEqual(
    state.participants.filter((p) => p.user_id === BOB).map((p) => [p.name, p.avatar]),
    [["bob", "cd"]],
  );
});

test("passes new names of the channel, the group and the server on", async (t) => {
  let guildName = "Birds";
  const sql = async (query, ...args) => {
    if (!query.includes("FROM guilds WHERE k = ?")) return [];
    assert.deepEqual(args, ["1".padStart(20, "0")]);
    return [{ name: guildName }];
  };
  const world = discord({ sql });
  t.after(world.unload);
  await world.settle();
  await inCall(world);
  const place = () => {
    const { guild_name, channel_name } = world.last("rd_call_state").call;
    return [guild_name, channel_name];
  };
  assert.deepEqual(place(), ["Birds", "Nest"]);
  world.emit("channelUpdate", { id: "5", name: "Tree", type: 2 });
  await world.settle();
  assert.deepEqual(place(), ["Birds", "Tree"]);
  // Sunbird has no signal for this one.
  guildName = "Owls";
  await world.settle();
  await world.settle();
  assert.deepEqual(place(), ["Owls", "Tree"]);

  world.emit("channelCreate", { id: "8", type: 3, recipients: [{ id: ANN, username: "ann" }, { id: BOB, username: "bob" }] });
  world.emit("voiceStateUpdate", { user_id: ME, channel_id: "8", session_id: "s1" });
  await world.settle();
  assert.equal(place()[1], "ann, bob");
  world.emit("channelUpdate", { id: "8", type: 3, name: "Friends" });
  await world.settle();
  assert.equal(place()[1], "Friends");
  world.emit("channelUpdate", { id: "8", name: null });
  await world.settle();
  assert.equal(place()[1], "ann, bob");
});

test("takes a server's new name from the gateway if Sunbird tells it", async (t) => {
  const world = discord({ signals: ["guildUpdate"] });
  t.after(world.unload);
  await world.settle();
  await inCall(world);
  world.emit("guildUpdate", { id: "1", name: "Owls" });
  await world.settle();
  assert.equal(world.last("rd_call_state").call.guild_name, "Owls");
});

test("shows how it is going", async (t) => {
  const world = discord();
  t.after(world.unload);
  await world.settle();
  assert.equal(world.schema.status.description, "Waiting for Rizzy Deck.");
  world.status = {
    running: true,
    client: "rizzy-deck 0.1.0",
    error: null,
    tap: { state: "needs_restart", message: "Restart Discord." },
  };
  await world.settle();
  assert.equal(world.schema.status.description, "Connected to rizzy-deck 0.1.0. Restart Discord.");
  assert.equal(world.schema.status.variant, "danger");
  world.values.kinds = ["voices"];
  world.status = { running: false };
  world.spec.kinds.onChange();
  assert.equal(world.last("rd_configure").streams, false);
  assert.equal(world.schema.status.description, "Turned off.");
  assert.equal(world.schema.status.variant, undefined);
});

test("says how to install it", async (t) => {
  const world = discord({ hash: "__NATIVE_SHA256__" });
  t.after(world.unload);
  await world.settle();
  assert.match(world.schema.status.description, /install\.sh/);
  assert.equal(world.calls.length, 0);
});
