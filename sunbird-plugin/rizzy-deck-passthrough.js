// @name Rizzy Deck Passthrough
// @description Makes every voice, stream and camera of your current call available to Rizzy Deck, live.
// @version 0.1.0
// @author rizzy-deck
// @platform linux-x86_64
// @permissions gateway native

"use strict";

(() => {
  const NATIVE_URL = "https://localhost/rizzy-deck/deck_sunbird_native";
  // Filled in by scripts/install.sh.
  const NATIVE_SHA256 = "__NATIVE_SHA256__";

  const STATUS_EVERY_MS = 3000;
  // Several events tend to come at once, as when a call is joined.
  const GATHER_MS = 50;
  // Discord may put an unknown user into its cache a little later.
  const LOOK_AGAIN_MS = 5000;
  // Sunbird does not tell when a server is renamed, but Discord's cache knows.
  const PLACE_EVERY_MS = 30000;
  const GROUP_CHANNEL = 3;

  let native = null;
  let unloaded = false;

  /** What the gateway said so far. Ids are strings. */
  const known = {
    /** Every signed-in account; Discord keeps all of them connected. */
    accounts: new Set(),
    /** By account: the voice session of this client, as opposed to the phone's. */
    sessions: new Map(),
    /** By user: { channel, guild, muted, deafened, streaming, camera } */
    voices: new Map(),
    /** By user: { name, avatar } */
    users: new Map(),
    guilds: new Map(),
    /** By channel: { name, given, people, type, peer } */
    channels: new Map(),
    /** The account that is in a call, or else the one that is open. */
    me: null,
    /** The call: { channel, guild } */
    call: null,
  };

  // ---- Settings ----

  const changed = { onChange: () => configure() };
  const schema = {
    status: {
      type: "notice",
      title: "Status",
      description: "Starting…",
    },
    enabled: {
      type: "switch",
      title: "Pass Calls Through",
      description:
        "Let Rizzy Deck on this computer see and hear your current call. While Rizzy Deck is closed this does next to nothing. After turning it off and on during a call, join the call again.",
      default: true,
      ...changed,
    },
    kinds: {
      type: "multiselect",
      title: "What to Pass Through",
      description:
        "Who speaks is always told, for yourself only with your microphone on. Discord receives a stream only while you watch it. If neither streams nor cameras were chosen when Discord started, turning them on takes a restart.",
      options: [
        { value: "voices", label: "Voices of other people" },
        { value: "microphone", label: "Your microphone" },
        { value: "streams", label: "Go Live streams with sound" },
        { value: "cameras", label: "Cameras" },
      ],
      default: ["voices", "microphone", "streams", "cameras"],
      ...changed,
    },
    microphoneSource: {
      type: "text",
      title: "Microphone",
      description:
        'Name of the PulseAudio or PipeWire source, as "pactl list short sources" shows it. Leave empty for the default one.',
      default: "",
      ...changed,
    },
    keepVideoReady: {
      type: "switch",
      title: "Keep Video Ready",
      description:
        "Streams and cameras opened before Rizzy Deck was connected may have to be closed and opened again. With this on Discord always decodes them in a way that can be passed through, which takes a little more memory traffic.",
      default: false,
      ...changed,
    },
  };
  const settings = phoenix.settings.define(schema);

  function config() {
    const kinds = settings.kinds || [];
    return {
      enabled: Boolean(settings.enabled),
      voices: kinds.includes("voices"),
      microphone: kinds.includes("microphone"),
      streams: kinds.includes("streams"),
      cameras: kinds.includes("cameras"),
      microphone_source: String(settings.microphoneSource || "").trim(),
      keep_video_ready: Boolean(settings.keepVideoReady),
    };
  }

  function configure() {
    showStatus(call("rd_configure", config()));
  }

  // ---- Status ----

  function describe(status) {
    if (!status) return { text: "The native library is not loaded.", bad: true };
    if (status.error) return { text: `Problem: ${status.error}`, bad: true };
    if (!status.running) return { text: "Turned off.", bad: false };
    const tap = status.tap || {};
    const link = status.client ? `Connected to ${status.client}.` : "Waiting for Rizzy Deck.";
    const bad = tap.state === "needs_restart" || tap.state === "unsupported";
    return { text: tap.message ? `${link} ${tap.message}` : link, bad };
  }

  function showStatus(status) {
    showText(describe(status));
  }

  function showText({ text, bad }) {
    if (schema.status.description === text) return;
    schema.status.description = text;
    if (bad) schema.status.variant = "danger";
    else delete schema.status.variant;
    // Defining the settings again changes the text, and assigning one redraws an open page.
    phoenix.settings.define(schema);
    settings.keepVideoReady = Boolean(settings.keepVideoReady);
  }

  async function watchStatus() {
    while (!unloaded) {
      showStatus(call("rd_status"));
      await phoenix.sleep(STATUS_EVERY_MS);
    }
  }

  function call(name, argument) {
    if (native === null || unloaded) return null;
    try {
      const text = argument === undefined ? "" : JSON.stringify(argument);
      return JSON.parse(phoenix.native.call(native, name, text));
    } catch (error) {
      phoenix.log.error(`${name}: ${error}`);
      return { error: String(error) };
    }
  }

  // ---- The call ----

  function person(id) {
    const voice = known.voices.get(id);
    const user = known.users.get(id) || {};
    return {
      user_id: id,
      name: user.name || `User ${id}`,
      avatar: user.avatar || null,
      is_self: id === known.me,
      muted: voice.muted,
      deafened: voice.deafened,
      streaming: voice.streaming,
      camera: voice.camera,
    };
  }

  function callState() {
    if (!known.call) return { call: null, participants: [] };
    const { channel, guild } = known.call;
    const people = [...known.voices].filter(([, voice]) => voice.channel === channel);
    const participants = people.map(([id]) => person(id)).sort((a, b) => (a.user_id < b.user_id ? -1 : 1));
    const info = known.channels.get(channel) || {};
    let kind = "server";
    let name = info.name;
    if (!guild) {
      kind = info.type === GROUP_CHANNEL ? "dm_group" : "dm";
      if (kind === "dm") {
        const other = info.peer || (participants.find((p) => !p.is_self) || {}).user_id;
        name = (known.users.get(other) || {}).name || name;
      }
    }
    return {
      call: {
        kind,
        guild_id: guild,
        guild_name: guild ? known.guilds.get(guild) || `Server ${guild}` : "",
        channel_id: channel,
        channel_name: name || (guild ? `Channel ${channel}` : "Direct message"),
      },
      participants,
    };
  }

  let gathering = false;
  let told = "";

  /** Tells the native library about the call soon, if anything about it is different. */
  function changedCall() {
    if (gathering || native === null || unloaded) return;
    gathering = true;
    phoenix.sleep(GATHER_MS).then(() => {
      gathering = false;
      tellCall();
    });
  }

  function tellCall() {
    if (native === null || unloaded) return;
    const state = callState();
    const text = JSON.stringify(state);
    if (text === told) return;
    told = text;
    call("rd_call_state", state);
    lookUpUsers(state.participants.map((p) => p.user_id));
  }

  function setCall(next) {
    known.call = next;
  }

  /** Takes a voice state. Returns whether it concerns the call. */
  function takeVoice(state, guildOfEvent) {
    if (!state || !state.user_id) return false;
    const id = String(state.user_id);
    const channel = state.channel_id ? String(state.channel_id) : null;
    const guild = state.guild_id ? String(state.guild_id) : guildOfEvent || null;
    const before = known.voices.get(id);
    if (state.member) takeUser(state.member.user);

    const mine = known.accounts.has(id);
    const session = known.sessions.get(id);
    // The user is in a call with another device, which Discord shows but does not play here.
    const elsewhere = mine && session && state.session_id && String(state.session_id) !== session;

    if (channel) {
      known.voices.set(id, {
        channel,
        guild,
        muted: Boolean(state.self_mute || state.mute),
        deafened: Boolean(state.self_deaf || state.deaf),
        streaming: Boolean(state.self_stream),
        camera: Boolean(state.self_video),
      });
    } else {
      known.voices.delete(id);
    }

    if (mine && channel && !elsewhere && (!known.call || known.me === id)) {
      known.me = id;
      setCall({ channel, guild });
      return true;
    }
    if (mine && known.me === id && known.call) {
      setCall(null);
      return true;
    }
    const current = known.call && known.call.channel;
    return Boolean(current) && (channel === current || (before && before.channel === current));
  }

  // ---- Names ----

  /** Keeps what is known when the new payload says less. */
  function takeUser(user) {
    if (!user || !user.id) return;
    const id = String(user.id);
    const before = known.users.get(id) || {};
    known.users.set(id, {
      name: user.global_name || user.username || before.name || "",
      avatar: user.avatar === undefined ? before.avatar : user.avatar,
    });
  }

  function takeGuild(guild) {
    if (!guild || !guild.id) return;
    const id = String(guild.id);
    const name = (guild.properties && guild.properties.name) || guild.name;
    if (name) known.guilds.set(id, String(name));
    for (const channel of guild.channels || []) takeChannel(channel);
    for (const state of guild.voice_states || []) takeVoice(state, id);
  }

  function takeChannel(channel) {
    if (!channel || !channel.id) return;
    // An update may leave out what has not changed.
    const before = known.channels.get(String(channel.id)) || {};
    const type = channel.type === undefined ? before.type || 0 : Number(channel.type);
    let { people = "", peer } = before;
    if (channel.recipients) {
      channel.recipients.forEach(takeUser);
      const ids = channel.recipients.map((user) => String(user.id)).filter((id) => !known.accounts.has(id));
      people = ids.map((id) => (known.users.get(id) || {}).name).filter(Boolean).join(", ");
      peer = type === 1 ? ids[0] : undefined;
    }
    // A group without a name is called by its people.
    const given = channel.name === undefined ? before.given : channel.name;
    known.channels.set(String(channel.id), { name: String(given || people), given, people, type, peer });
  }

  const looking = new Set();

  /** Asks Discord's cache, which keys users by padded id, for those without a name. */
  async function lookUpUsers(ids) {
    const missing = ids.filter((id) => !(known.users.get(id) || {}).name && !looking.has(id));
    if (missing.length === 0 || !phoenix.stores) return;
    missing.forEach((id) => looking.add(id));
    const field = (name) => `json_extract(CAST(v AS TEXT), '$.${name}') AS ${name}`;
    try {
      const rows = await phoenix.stores.sql(
        `SELECT ${["id", "username", "global_name", "avatar"].map(field).join(", ")} ` +
          `FROM users WHERE k IN (${missing.map(() => "?").join(",")})`,
        ...missing.map((id) => id.padStart(20, "0")),
      );
      rows.forEach(takeUser);
      if (rows.length > 0) changedCall();
    } catch (error) {
      phoenix.log.warn(`names of users: ${error}`);
    }
    await phoenix.sleep(LOOK_AGAIN_MS);
    missing.forEach((id) => looking.delete(id));
    if (unloaded || !known.call) return;
    const here = (id) => (known.voices.get(id) || {}).channel === known.call.channel;
    lookUpUsers(missing.filter(here));
  }

  /** Discord is not told about servers it knows already, so their names are only in its cache. */
  async function lookUpPlaces() {
    if (!phoenix.stores) return;
    try {
      const guilds = await phoenix.stores.sql(
        "SELECT CAST(k AS TEXT) AS id, json_extract(CAST(v AS TEXT), '$.properties.name') AS name FROM guilds",
      );
      for (const { id, name } of guilds) {
        const plain = String(id).replace(/^0+/, "");
        if (name && !known.guilds.has(plain)) known.guilds.set(plain, String(name));
      }
      const channels = await phoenix.stores.sql(
        "SELECT json_extract(CAST(v AS TEXT), '$.id') AS id, json_extract(CAST(v AS TEXT), '$.name') AS name, " +
          "json_extract(CAST(v AS TEXT), '$.type') AS type FROM channels " +
          "WHERE json_extract(CAST(v AS TEXT), '$.type') IN (2, 13)",
      );
      for (const channel of channels) {
        if (channel.name && !known.channels.has(String(channel.id))) takeChannel(channel);
      }
      changedCall();
    } catch (error) {
      phoenix.log.warn(`names of servers and channels: ${error}`);
    }
  }

  /** Asks Discord's cache for the names of the place of the call, which may have changed. */
  async function lookUpPlace() {
    const current = known.call;
    if (!phoenix.stores || !current || !current.guild) return;
    const key = (id) => id.padStart(20, "0");
    try {
      const [guild] = await phoenix.stores.sql(
        "SELECT json_extract(CAST(v AS TEXT), '$.properties.name') AS name FROM guilds WHERE k = ?",
        key(current.guild),
      );
      if (guild && guild.name) known.guilds.set(current.guild, String(guild.name));
      changedCall();
    } catch (error) {
      phoenix.log.warn(`name of the server: ${error}`);
    }
  }

  async function watchPlace() {
    while (!unloaded) {
      await phoenix.sleep(PLACE_EVERY_MS);
      if (!unloaded) await lookUpPlace();
    }
  }

  // ---- Events ----

  function on(signal, take) {
    if (!signal) return;
    phoenix.on(signal, (payload) => {
      try {
        if (payload && take(payload) !== false) changedCall();
      } catch (error) {
        phoenix.log.warn(`event: ${error}`);
      }
    });
  }

  function takeReady(payload) {
    if (payload.user && payload.user.id) {
      const id = String(payload.user.id);
      // A new connection of an account tells its voice states again.
      if (known.accounts.has(id)) known.voices.clear();
      known.accounts.add(id);
      takeUser(payload.user);
      if (payload.session_id) known.sessions.set(id, String(payload.session_id));
      if (!known.call && !known.me) known.me = id;
    }
    (payload.users || []).forEach(takeUser);
    (payload.private_channels || []).forEach(takeChannel);
    (payload.guilds || []).forEach(takeGuild);
  }

  async function start() {
    const here = phoenix.here ? phoenix.here() : null;
    if (here && here.userId) {
      known.me = String(here.userId);
      known.accounts.add(known.me);
    }
    const { gateway } = phoenix;
    if (gateway) {
      on(gateway.ready, takeReady);
      on(gateway.guildCreate, takeGuild);
      on(gateway.guildUpdate, takeGuild);
      on(gateway.channelCreate, takeChannel);
      on(gateway.channelUpdate, takeChannel);
      on(gateway.voiceStateUpdate, (state) => takeVoice(state));
    }
    // Each account has a cache of its own.
    if (phoenix.onAccountSwitch) phoenix.onAccountSwitch(() => lookUpPlaces());
    lookUpPlaces();

    if (!phoenix.native) {
      showText({ text: "Allow native code for this plugin to use it.", bad: true });
      return;
    }
    if (!/^[0-9a-f]{64}$/.test(NATIVE_SHA256)) {
      showText({ text: "Install the plugin with sunbird-plugin/scripts/install.sh.", bad: true });
      return;
    }
    try {
      const id = await phoenix.native.load(NATIVE_URL, NATIVE_SHA256);
      if (unloaded) return;
      native = id;
    } catch (error) {
      phoenix.log.error(`native library: ${error}`);
      showText({ text: `The native library could not be loaded: ${error}`, bad: true });
      return;
    }
    configure();
    tellCall();
    watchStatus();
    watchPlace();
  }

  phoenix.onUnload(() => {
    unloaded = true;
  });

  start();
})();
