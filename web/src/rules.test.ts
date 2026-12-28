// The rules every screen follows, checked on the source. AGENTS.md says what they are for.
import { expect, test } from "bun:test";
import { join } from "node:path";
import { type AST, parse } from "svelte/compiler";

const WORDS = /\p{L}/u;
const TEXT_ATTRIBUTES =
  /^(alt|title|placeholder|label|aria-(label|description|placeholder|roledescription|valuetext))$/;

// The syntax tree mixes Svelte's own nodes with those of JavaScript.
type Node = { type: string; [key: string]: unknown };
const isNode = (value: unknown): value is Node =>
  typeof value === "object" && value !== null && "type" in value;

/** Every node inside `value`, itself included. */
function* walk(value: unknown): Generator<Node> {
  if (isNode(value)) yield value;
  if (typeof value !== "object" || value === null) return;
  for (const part of Object.values(value)) yield* walk(part);
}

/** The words an expression can turn into on the screen. Not those it only compares or passes on. */
function wordsIn(expression: unknown): string[] {
  if (!isNode(expression)) return [];
  const { type, left, right, consequent, alternate } = expression;
  if (type === "Literal") return typeof expression.value === "string" ? [expression.value] : [];
  if (type === "TemplateLiteral") {
    const quasis = expression.quasis as { value: { cooked: string } }[];
    return [
      ...quasis.map((part) => part.value.cooked),
      ...(expression.expressions as unknown[]).flatMap(wordsIn),
    ];
  }
  if (type === "ConditionalExpression") return [consequent, alternate].flatMap(wordsIn);
  if (type === "LogicalExpression") return [left, right].flatMap(wordsIn);
  return type === "BinaryExpression" && expression.operator === "+"
    ? [left, right].flatMap(wordsIn)
    : [];
}

const textIn = (parts: unknown) =>
  [parts].flat().flatMap((part) => {
    if (!isNode(part)) return [];
    if (part.type === "Text") return [part.data as string];
    return part.type === "ExpressionTag" ? wordsIn(part.expression) : [];
  });

/** Words on the screen, or read out, that don't come from messages/. */
function untranslated(source: string): string[] {
  const found = [...walk(parse(source, { modern: true }).fragment)].flatMap((node) => {
    if (node.type === "Fragment") return textIn(node.nodes);
    return node.type === "Attribute" && TEXT_ATTRIBUTES.test(node.name as string)
      ? textIn(node.value)
      : [];
  });
  return found.filter((text) => WORDS.test(text)).map((text) => text.trim());
}

/** Values in `source` that belong in theme.css. */
function ownStyle(source: string, file: string): string[] {
  const found: string[] =
    source.match(
      /#(?:[0-9a-f]{3,4}|[0-9a-f]{6}|[0-9a-f]{8})(?![\w-])|\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch|color)\(|@fontsource/gi,
    ) ?? [];
  const values: string[] = [];
  let css = file.endsWith(".css") ? source : "";
  if (file.endsWith(".svelte")) {
    const tree: AST.Root = parse(source, { modern: true });
    css = tree.css?.content.styles ?? "";
    for (const node of walk(tree.fragment)) {
      // The page policy refuses it in some browsers and not in others.
      if (node.type === "Attribute" && node.name === "style") found.push("style=");
      const styled =
        node.type === "StyleDirective" ||
        (node.type === "Attribute" && /^(fill|stroke|color)$/.test(node.name as string));
      if (styled) values.push(...textIn(node.value));
    }
  }
  for (const [, name, value] of css
    .replace(/\/\*.*?\*\//gs, "")
    .matchAll(/([\w-]+)\s*:\s*([^;{}]+)[;}]/g)) {
    const themed = /^inherit$|^[^,]*var\(--rf-font-[\w-]+\)$/.test(value!.trim());
    if (/^font(-family)?$/.test(name!) && !themed) found.push(value!.trim());
    values.push(value!);
  }
  // Color names. `currentColor` and `transparent` aren't colors of their own.
  const names = values.flatMap(
    (value) => value.replace(/var\([^)]*\)/g, "").match(/(?<![\w-])[a-z]+(?![\w(-])/gi) ?? [],
  );
  return [
    ...found,
    ...names.filter(
      (name) => !/^(currentcolor|transparent)$/i.test(name) && Bun.color(name, "hex"),
    ),
  ];
}

/** Ways to reach a server that aren't the toolkit. */
const calls = (source: string): string[] =>
  source.match(/\b(?:fetch|EventSource|WebSocket|WebTransport|XMLHttpRequest|sendBeacon)\b/g) ?? [];

const ours = [...new Bun.Glob("**/*.{svelte,ts,css,html}").scanSync(import.meta.dir)].filter(
  (file) => !file.startsWith("paraglide/") && !file.endsWith(".test.ts"),
);
async function everyFile(check: (source: string, file: string) => string[]) {
  expect(ours).toContain("lib/screens/SignIn.svelte");
  const found: Record<string, string[]> = {};
  for (const file of ours) {
    const wrong = check(await Bun.file(join(import.meta.dir, file)).text(), file);
    if (wrong.length > 0) found[file] = wrong;
  }
  expect(found).toEqual({});
}

test("all text comes from messages/", () =>
  everyFile((source, file) => (file.endsWith(".svelte") ? untranslated(source) : [])));

test("colors and fonts come from theme.css", () =>
  everyFile((source, file) => (file === "lib/theme.css" ? [] : ownStyle(source, file))));

// Subtitles come as they are read, at the address of a video pass. That is a player's, and not in the toolkit.
test("only the toolkit talks to the server", () =>
  everyFile((source, file) => (file === "lib/films/subtitles.ts" ? [] : calls(source))));

test("the check on text finds what isn't translated, and nothing else", () => {
  const bad = `<svelte:head><title>Hi</title></svelte:head>
    {#if a}<h1>One {b}</h1>{/if}
    <img alt="Two" /><input placeholder="Three" title={c ? "Four" : m.d()} aria-label={"Five"} />
    <p>{"Six"}{e || "Seven"}{\`Eight \${f}\`}{"Nine " + g}</p>
    <Card label="Ten" />{#snippet h()}<b>Eleven</b>{/snippet}`;
  const words = [
    "Hi",
    "One",
    "Two",
    "Three",
    "Four",
    "Five",
    "Six",
    "Seven",
    "Eight",
    "Nine",
    "Ten",
    "Eleven",
  ];
  expect(untranslated(bad).toSorted()).toEqual(words.toSorted());
  const good = `<script>const a = "word";</script>
    {#if a === "word"}<img alt="" class="big" src={"poster"} /><p>{m.b()} · {format(c, "short")} 5</p>{/if}
    <Spot name="home" /><style>p { content: "word"; }</style>`;
  expect(untranslated(good)).toEqual([]);
});

test("the check on styles finds what isn't from the theme, and nothing else", () => {
  const bad = `<p style="margin: 0" style:color="red">x</p><path fill="white" />
    <style>
      a { color: #fff; background: rgb(0 0 0); border: 1px solid tan }
      b { font-family: Arial, sans-serif; }
      i { font: 1rem Arial; }
    </style>`;
  const found = [
    "#fff",
    "1rem Arial",
    "Arial, sans-serif",
    "red",
    "rgb(",
    "style=",
    "tan",
    "white",
  ];
  expect(ownStyle(bad, "Bad.svelte").toSorted()).toEqual(found);
  expect(ownStyle("a { color: blue; }", "bad.css")).toEqual(["blue"]);
  expect(ownStyle('import "@fontsource/x"; node.style.color = "#aabbcc";', "bad.ts")).toEqual([
    "@fontsource",
    "#aabbcc",
  ]);
  const good = `{#each a as b}<a href="#add-one" style:width={b}>x</a>{/each}
    <style>
      /* red */
      a { font: inherit; color: var(--rf-red); background: transparent; border: 1px solid currentColor; font-family: var(--rf-font-text); white-space: nowrap; }
    </style>`;
  expect(ownStyle(good, "Good.svelte")).toEqual([]);
});

test("the check on calls finds every way around the toolkit", () => {
  const bad = `fetch("/v1"); const get = window.fetch; new EventSource("/"); new WebSocket("/"); navigator.sendBeacon("/");
    export const load = ({ fetch }) => fetch("/v1"); new XMLHttpRequest();`;
  expect(calls(bad)).toHaveLength(8);
  expect(calls(`import { createClient } from "@rustfin/toolkit"; client.getServer();`)).toEqual([]);
});
