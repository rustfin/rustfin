// The app in a browser: it starts under its page policy, its parts can be replaced, and everyone can use it.
import { AxeBuilder } from "@axe-core/playwright";
import { expect, type Page, test as base } from "@playwright/test";
import { gzipSync } from "node:zlib";

/** Fails when a page complains: a script the page policy refuses only shows up in the console. */
const test = base.extend<{ quiet: void }>({
  quiet: [
    async ({ page }, use) => {
      const said: string[] = [];
      page.on("console", (line) => line.type() === "error" && said.push(line.text()));
      page.on("pageerror", (error) => said.push(error.message));
      await use();
      expect(said).toEqual([]);
    },
    { auto: true },
  ],
});

const PHONE = { width: 390, height: 844 };
const COMPUTER = { width: 1280, height: 800 };
const TV = { width: 1920, height: 1080 };

const name = (page: Page) => page.getByLabel("Name");
const password = (page: Page) => page.getByLabel("Password", { exact: true });
const submit = (page: Page) => page.getByRole("button", { name: "Sign in" });
const title = (page: Page) => page.getByRole("heading", { level: 1 });

/** What a screen reader and the browser's own rules would trip over. */
async function expectAccessible(page: Page) {
  // Late fonts would move the text while it's being judged.
  await page.evaluate(() => document.fonts.ready);
  const { violations } = await new AxeBuilder({ page })
    .withTags(["wcag2a", "wcag2aa", "wcag21a", "wcag21aa", "wcag22aa", "best-practice"])
    .analyze();
  expect(
    violations.map(({ id, nodes }) => ({ id, nodes: nodes.map((node) => node.html) })),
  ).toEqual([]);
}

test("a refused sign-in says so, and the password is ready to be typed again", async ({ page }) => {
  await page.goto("/sign-in");
  await expect(page).toHaveTitle("Sign in - Rustfin");
  const error = page.getByRole("alert");

  await submit(page).click();
  await expect(error).toHaveText("Type your name and your password.");
  await expect(name(page)).toBeFocused();

  await name(page).fill("alex");
  await password(page).fill("not the password");
  await page.getByRole("button", { name: "Show password" }).click();
  await expect(password(page)).toHaveAttribute("type", "text");
  await page.getByRole("button", { name: "Hide password" }).click();
  await expect(password(page)).toHaveAttribute("type", "password");
  await password(page).press("Enter");
  await expect(error).toHaveText("That name and password don't match. Try again.");
  await expect(password(page)).toBeFocused();
  await expect(password(page)).toHaveAccessibleDescription(
    "That name and password don't match. Try again.",
  );
  await page.keyboard.type("another one");
  await expect(password(page)).toHaveValue("another one");
  await expect(name(page)).toHaveValue("alex");
});

test("a screen and a plugin panel take their place without touching the route", async ({
  page,
}) => {
  await page.goto("/no/such/page");
  await expect(title(page)).toHaveText("Page not found");
  await page.evaluate(() => {
    customElements.define(
      "test-panel",
      class extends HTMLElement {
        connectedCallback() {
          this.textContent = "from a plugin";
        }
      },
    );
    window.rustfin.addPanel("sign-in.below", "test-panel");
  });
  await page.getByRole("link", { name: "Go to the start page" }).click();
  await expect(title(page)).toHaveText("Sign in");
  await expect(page.locator("main test-panel")).toHaveText("from a plugin");
  // The page's title is read out, and must not be seen.
  const announcer = page.locator("#svelte-announcer");
  await expect(announcer).toHaveText("Sign in - Rustfin");
  expect(await announcer.boundingBox()).toMatchObject({ width: 1, height: 1 });

  await page.goto("/no/such/page");
  await expect(title(page)).toHaveText("Page not found");
  await page.evaluate(() => {
    // What the Svelte compiler makes of a component: a function that puts its elements before a marker.
    const screen = (marker: Comment) => marker.before("another sign-in");
    window.rustfin.replaceScreen("sign-in", async () => ({ default: screen as never }));
  });
  await page.getByRole("link", { name: "Go to the start page" }).click();
  await expect(page.getByText("another sign-in")).toBeVisible();
  await expect(page).toHaveURL("/sign-in");
  await expect(title(page)).toHaveCount(0);
});

test("a theme changes the look, and nothing outside the app's own settings", async ({ page }) => {
  await page.goto("/sign-in");
  await expect(title(page)).toBeVisible();
  await page.evaluate(() =>
    window.rustfin.applyTheme({
      "--rf-accent": "#00ff00",
      "--rf-size-title": "20px",
      "--rf-made-up": "1",
      "--other": "1",
      display: "none",
    }),
  );
  await expect(submit(page)).toHaveCSS("background-color", "rgb(0, 255, 0)");
  await expect(title(page)).toHaveCSS("font-size", "20px");
  const style = await page.locator("html").getAttribute("style");
  expect(
    style!
      .split(";")
      .map((part) => part.split(":")[0]!.trim())
      .filter(Boolean),
  ).toEqual(["--rf-accent", "--rf-size-title"]);
});

test("in the TV layout the arrow keys reach everything, and always show where you are", async ({
  page,
}) => {
  await page.setViewportSize(TV);
  await page.goto("/no/such/page?layout=tv");
  const focused = page.locator(":focus");
  const expectLit = async () => {
    const lit = await focused.evaluate((node) => {
      const { outlineColor, outlineStyle, outlineWidth, outlineOffset } = getComputedStyle(node);
      const box = node.getBoundingClientRect();
      const room = parseFloat(outlineWidth) + parseFloat(outlineOffset);
      const whole =
        box.top >= room &&
        box.left >= room &&
        box.right <= innerWidth - room &&
        box.bottom <= innerHeight - room;
      return { outlineColor, outlineStyle, wide: parseFloat(outlineWidth) >= 4, whole };
    });
    expect(lit).toEqual({
      outlineColor: "rgb(255, 201, 119)",
      outlineStyle: "solid",
      wide: true,
      whole: true,
    });
  };
  await expect(page.getByRole("link", { name: "Go to the start page" })).toBeFocused();
  await expectLit();
  // A panel with something in it to press, made without knowing about TVs.
  await page.evaluate(() => {
    customElements.define(
      "test-panel",
      class extends HTMLElement {
        connectedCallback() {
          this.append(Object.assign(document.createElement("button"), { textContent: "Panel" }));
        }
      },
    );
    window.rustfin.addPanel("sign-in.below", "test-panel");
  });
  await page.keyboard.press("Enter");
  // The address no longer says so: the choice was kept.
  await expect(page).toHaveURL("/sign-in");
  await expect(name(page)).toBeFocused();
  await expectLit();

  const stops = [
    name(page),
    password(page),
    page.getByRole("button", { name: "Show password" }),
    submit(page),
    page.getByRole("button", { name: "Panel" }),
  ];
  // Everything a mouse could press is on that list.
  await expect(page.locator("a, button, input")).toHaveCount(stops.length);
  for (const stop of stops.slice(1)) {
    await page.keyboard.press("ArrowDown");
    await expect(stop).toBeFocused();
    await expectLit();
  }
  await page.keyboard.press("ArrowDown");
  await expect(stops.at(-1)!).toBeFocused();
  for (const stop of stops.slice(0, -1).reverse()) {
    await page.keyboard.press("ArrowUp");
    await expect(stop).toBeFocused();
    await expectLit();
  }

  // In a field, left and right move through the text.
  await page.keyboard.type("alx");
  await page.keyboard.press("ArrowLeft");
  await page.keyboard.type("e");
  await expect(name(page)).toHaveValue("alex");

  // One press is one press: twice would show the password and hide it again.
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("ArrowDown");
  await page.keyboard.press("Enter");
  await expect(page.getByRole("button", { name: "Hide password" })).toBeFocused();
  await expect(password(page)).toHaveAttribute("type", "text");

  // After the focus was moved by something else, and after it was lost.
  await submit(page).focus();
  await page.keyboard.press("ArrowUp");
  await expect(page.getByRole("button", { name: "Hide password" })).toBeFocused();
  await focused.evaluate((node: HTMLElement) => node.blur());
  await page.keyboard.press("ArrowDown");
  await expect(name(page)).toBeFocused();

  await page.goto("/sign-in?layout=normal");
  await expect(title(page)).toBeVisible();
  await page.goto("/sign-in");
  await expect(title(page)).toBeVisible();
  await expect(page.locator("html")).not.toHaveAttribute("data-layout");
});

for (const [size, address] of [
  [PHONE, "/sign-in"],
  [COMPUTER, "/sign-in"],
  [TV, "/sign-in"],
  [TV, "/sign-in?layout=tv"],
] as const) {
  test(`nothing stands in anyone's way at ${size.width} px, ${address}`, async ({ page }) => {
    await page.setViewportSize(size);
    await page.goto(address);
    await expect(title(page)).toBeVisible();
    await expectAccessible(page);
    await submit(page).click();
    await expect(page.getByRole("alert")).not.toBeEmpty();
    await expectAccessible(page);
    await page.goto("/no/such/page");
    await expect(title(page)).toBeVisible();
    await expectAccessible(page);
  });
}

test("fits a narrow phone, with room for a thumb", async ({ page }) => {
  await page.setViewportSize({ width: 320, height: 568 });
  for (const address of ["/sign-in", "/no/such/page"]) {
    await page.goto(address);
    await expect(title(page)).toBeVisible();
    expect(await page.evaluate(() => document.documentElement.scrollWidth)).toBe(320);
    for (const stop of await page.locator("a, button, input").all()) {
      expect((await stop.boundingBox())!.height).toBeGreaterThanOrEqual(44);
    }
  }
});

test("the first load is small, and only a TV loads the arrow keys", async ({ browser }) => {
  const kilobytes = async (address: string) => {
    const context = await browser.newContext();
    const page = await context.newPage();
    const scripts: Promise<Buffer>[] = [];
    page.on(
      "response",
      (answer) => new URL(answer.url()).pathname.endsWith(".js") && scripts.push(answer.body()),
    );
    await page.goto(address, { waitUntil: "networkidle" });
    await expect(title(page)).toBeVisible();
    const sizes = (await Promise.all(scripts)).map((script) => gzipSync(script).length);
    await context.close();
    return sizes.reduce((sum, size) => sum + size, 0) / 1000;
  };
  const normal = await kilobytes("/sign-in");
  const tv = await kilobytes("/sign-in?layout=tv");
  console.log(
    `first load: ${normal.toFixed(1)} KB of JavaScript, gzipped; TV layout ${tv.toFixed(1)} KB`,
  );
  // Decision 0007.
  expect(normal).toBeLessThanOrEqual(150);
  expect(normal).toBeGreaterThan(20);
  expect(tv).toBeGreaterThan(normal + 5);
});
