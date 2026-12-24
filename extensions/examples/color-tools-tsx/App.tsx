// Color Tools in TSX: a smaller twin of crates/deck-ext/src/color_tools, which is in Rust and also
// shows OKLCH, steps and contrast.
//
// This file runs once for the page, once for the panel, and once without a view in the background,
// where commands and palette queries arrive. `host.params.surface` says which one this is.

import { Clipboard, computed, host, mount, Scroll, signal, Storage, Text, View } from "nsh";
import {
  Deck,
  DeckButton,
  DeckField,
  DeckRow,
  DeckSection,
  DeckSwatch,
  DeckSwitch,
} from "deck/ui";

type Rgb = [number, number, number];
type Settings = { uppercase: boolean };

const SAVED = "saved";
const MAX_SAVED = 16;
const FORMATS = ["Hex", "RGB", "HSL"] as const;

const surface = host.params.surface as {
  kind: "page" | "panel" | "background";
  id: string;
  params: { color?: string } | null;
};

const settings = signal(host.params.settings as Settings);
host.on("deck.settings", (next: unknown) => settings.set(next as Settings));

// Colors.

function parse(text: string): Rgb | null {
  const s = text.trim().toLowerCase();
  const hex = /^#?([0-9a-f]{3}|[0-9a-f]{6})$/.exec(s)?.[1];
  if (hex) {
    const digits = hex.length === 3 ? [...hex].map((d) => d + d).join("") : hex;
    const n = parseInt(digits, 16);
    return [n >> 16, (n >> 8) & 255, n & 255];
  }
  const rgb = /^rgb\(\s*(\d+)[\s,]+(\d+)[\s,]+(\d+)\s*\)$/.exec(s);
  if (rgb) {
    const color = rgb.slice(1).map(Number) as Rgb;
    return color.every((c) => c <= 255) ? color : null;
  }
  const hsl = /^hsl\(\s*(\d+)(?:deg)?[\s,]+(\d+)%[\s,]+(\d+)%\s*\)$/.exec(s);
  if (hsl) {
    const [h, saturation, lightness] = hsl.slice(1).map(Number);
    return saturation <= 100 && lightness <= 100
      ? fromHsl(h % 360, saturation / 100, lightness / 100)
      : null;
  }
  return null;
}

function fromHsl(h: number, s: number, l: number): Rgb {
  const a = s * Math.min(l, 1 - l);
  const channel = (n: number) => {
    const k = (n + h / 30) % 12;
    return Math.round(255 * (l - a * Math.max(-1, Math.min(k - 3, 9 - k, 1))));
  };
  return [channel(0), channel(8), channel(4)];
}

function toHsl([r, g, b]: Rgb): [number, number, number] {
  const max = Math.max(r, g, b) / 255;
  const min = Math.min(r, g, b) / 255;
  const l = (max + min) / 2;
  const d = max - min;
  if (d === 0) return [0, 0, l];
  const [x, y, z] = [r / 255, g / 255, b / 255];
  const h = max === x ? ((y - z) / d + 6) % 6 : max === y ? (z - x) / d + 2 : (x - y) / d + 4;
  return [h * 60, d / (1 - Math.abs(2 * l - 1)), l];
}

function toHex(color: Rgb): string {
  return "#" + color.map((c) => c.toString(16).padStart(2, "0")).join("");
}

function formats(color: Rgb): string[] {
  const [h, s, l] = toHsl(color);
  const hex = toHex(color);
  return [
    settings().uppercase ? hex.toUpperCase() : hex,
    `rgb(${color.join(", ")})`,
    `hsl(${Math.round(h)}, ${Math.round(s * 100)}%, ${Math.round(l * 100)}%)`,
  ];
}

// Saved colors, in the storage all instances of the extension share.

async function saved(): Promise<string[]> {
  try {
    return JSON.parse((await Storage.getItem(SAVED)) ?? "[]");
  } catch {
    return [];
  }
}

async function save(hex: string): Promise<string[]> {
  const colors = [hex, ...(await saved()).filter((c) => c !== hex)].slice(0, MAX_SAVED);
  await Storage.setItem(SAVED, JSON.stringify(colors));
  return colors;
}

// The background instance.

function listen() {
  host.on("deck.command", (data: unknown) => {
    if ((data as { id: string }).id !== "random") return;
    const hex = toHex(fromHsl(Math.floor(Math.random() * 360), 0.6, 0.55));
    report(
      save(hex).then(() =>
        Deck.call("notifications.show", { title: "Saved a random color", body: hex }),
      ),
    );
  });
  host.on("deck.palette.query", (data: unknown) => {
    const { query, text } = data as { query: number; text: string };
    const color = parse(text);
    const rows = color
      ? [
          ...formats(color).map((value, i) => ({
            id: FORMATS[i],
            title: value,
            subtitle: `Copy ${FORMATS[i]}`,
            icon: "palette",
            action: { type: "copy", text: value },
          })),
          {
            id: "open",
            title: "Open in Color Tools (TSX)",
            subtitle: toHex(color),
            icon: "palette",
            action: { type: "page", page: "main", params: { color: toHex(color) } },
          },
        ]
      : [];
    report(Deck.call("palette.respond", { query, rows }));
  });
}

function report(call: Promise<unknown>) {
  call.catch((error) => console.warn(`${error.code}: ${error.message}`));
}

// The page and the panel.

const text = signal(surface.params?.color ?? "#22c55e");
const color = computed(() => parse(text()));

function Formats() {
  const copied = signal(-1);
  const copy = async (i: number) => {
    const value = color() && formats(color()!)[i];
    if (!value) return;
    await Clipboard.writeText(value);
    copied.set(i);
    setTimeout(() => copied() === i && copied.set(-1), 1500);
  };
  return (
    <DeckSection title="Formats">
      {FORMATS.map((name, i) => (
        <DeckRow
          title={name}
          value={color() ? formats(color()!)[i] : "–"}
          action={copied() === i ? "Copied" : "Copy"}
          disabled={!color()}
          onPress={() => copy(i)}
        />
      ))}
    </DeckSection>
  );
}

function Field() {
  return (
    <DeckField
      label="Color"
      placeholder="#22c55e, rgb(34 197 94), hsl(142 71% 45%)"
      mono
      autoFocus
      value={text()}
      invalid={!color()}
      onChange={({ value }) => text.set(value)}
    />
  );
}

function Page() {
  const colors = signal<string[]>([]);
  const refresh = () => report(saved().then(colors.set));
  refresh();
  // The background instance saves colors too.
  Storage.on("change", refresh);
  return (
    <Scroll class="flex-1">
      <View class="w-full max-w-[640px] self-center p-4 gap-4">
        <View class="flex-row gap-2">
          <View class="flex-1">
            <Field />
          </View>
          <DeckButton
            label="Save"
            variant="primary"
            disabled={!color()}
            onPress={() => color() && report(save(toHex(color()!)).then(colors.set))}
          />
        </View>
        <View
          class="h-16 rounded-lg border border-border"
          style={{ backgroundColor: color() ? toHex(color()!) : "transparent" }}
        />
        <Formats />
        <DeckSection title="Saved">
          <View class="px-2 flex-row flex-wrap gap-2">
            <Each of={colors()} key={(c) => c}>
              {(c) => (
                <DeckSwatch
                  color={c()}
                  label={c()}
                  selected={!!color() && toHex(color()!) === c()}
                  onPress={() => text.set(c())}
                />
              )}
            </Each>
          </View>
          {colors().length === 0 && (
            <Text class="px-2 text-[13px] text-muted-foreground">Save a color to keep it here.</Text>
          )}
        </DeckSection>
        <DeckSection title="Settings">
          <DeckSwitch
            label="Uppercase hex"
            checked={settings().uppercase}
            onChange={({ checked }) =>
              report(Deck.call("settings.set", { key: "uppercase", value: checked }))
            }
          />
        </DeckSection>
      </View>
    </Scroll>
  );
}

function Panel() {
  return (
    <View class="p-3 gap-3">
      <Field />
      <Formats />
    </View>
  );
}

if (surface.kind === "background") {
  listen();
  mount(() => <View />);
} else {
  mount(() => (surface.kind === "page" ? <Page /> : <Panel />));
}
