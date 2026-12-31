import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { importRequest, sendToPantry, shelfChoices } from "../browser-extension/extension/shared.mjs";
import { captureToastPlacement, renderToast } from "../browser-extension/extension/toast.mjs";

const image = {
  mediaType: "image",
  srcUrl: "https://example.org/picture?width=640#image",
  linkUrl: "https://example.org/gallery",
};

test("a selection remains literal even when it is a URL", () => {
  const selectionText = " https://example.org/選択\n";
  assert.deepEqual(importRequest("text", selectionText, "Work"), {
    version: 2,
    operation: "import",
    shelf: "Work",
    item: { kind: "text", text: selectionText },
  });
});

test("a direct image URL can be saved as either a link or an image", () => {
  assert.deepEqual(importRequest("image-url", image.srcUrl, null).item, { kind: "image-url", url: image.srcUrl });
  assert.deepEqual(importRequest("link", image.srcUrl, null).item, { kind: "link", url: image.srcUrl });
});

test("unsupported URLs and absent selections fail before handoff", () => {
  for (const srcUrl of [undefined, "blob:https://example.org/picture"]) {
    assert.throws(() => importRequest("image-url", srcUrl, null), { message: "unsupported-url" });
  }
  assert.throws(() => importRequest("link", "mailto:person@example.org", null), { message: "unsupported-url" });
  assert.throws(() => importRequest("link", "about:config", null), { message: "unsupported-url" });
  assert.throws(() => importRequest("text", undefined, null), { message: "invalid-request" });
});

test("each browser command sends its own value from a mixed click", async (context) => {
  const menus = [];
  const requests = [];
  const captures = [];
  const toasts = [];
  const notifications = [];
  const handlers = {};
  const firstSendStarted = Promise.withResolvers();
  const firstSendReply = Promise.withResolvers();
  const anchor = { x: 100, y: 120 };
  const viewport = { x: 0, y: 0, width: 640, height: 480 };
  const videoLink = "https://example.org/video-page";
  let toastAvailable = true;
  const event = (name) => ({ addListener: (listener) => { handlers[name] = listener; } });
  const api = {
    storage: {
      local: { get: async () => ({ shelf: "Work" }) },
    },
    runtime: {
      getURL: (path) => `moz-extension://pantry/${path}`,
      onInstalled: event("installed"),
      onMessage: event("message"),
      sendNativeMessage: async (_host, request) => {
        requests.push(request);
        if (requests.length === 1) {
          firstSendStarted.resolve();
          return firstSendReply.promise;
        }
        return { version: 2, status: "saved" };
      },
    },
    menus: {
      removeAll: async () => { menus.length = 0; },
      create: (entry, done) => { menus.push(entry); done(); },
      onClicked: event("contextMenu"),
    },
    pageAction: { onClicked: event("addressBar") },
    scripting: {
      executeScript: async ({ target, func, args }) => {
        assert.deepEqual(target, { tabId: 5, frameIds: [0] });
        if (func === renderToast) {
          toasts.push(args);
          return [{ result: true }];
        }
        assert.equal(func, captureToastPlacement);
        captures.push(args);
        return [{ result: toastAvailable ? { documentToken: args[0], anchor, viewport } : null }];
      },
    },
    notifications: { create: async (notice) => notifications.push(notice) },
  };
  globalThis.browser = api;
  context.after(() => { delete globalThis.browser; });
  await import("../browser-extension/extension/background.mjs");
  await handlers.installed();
  assert.equal(handlers.addressBar, undefined);
  assert.deepEqual(menus.map(({ contexts, title }) => [contexts, title]), [
    [["link"], "Send link to Pantry"],
    [["image"], "Send image to Pantry"],
    [["selection"], "Send selection to Pantry"],
    [["page"], "Send page to Pantry"],
  ]);

  const click = { ...image, selectionText: " sélection ", pageUrl: "https://example.org/page#section" };
  const tab = { id: 5, url: click.pageUrl };
  const firstSend = handlers.contextMenu({ ...click, menuItemId: menus[0].id }, tab);
  await firstSendStarted.promise;
  try {
    assert.deepEqual(toasts, [], "the native reply is still pending");
    assert.equal(captures.length, 1);
  } finally {
    firstSendReply.resolve({ version: 2, status: "saved" });
    await firstSend;
  }
  for (const menu of menus.slice(1)) await handlers.contextMenu({ ...click, menuItemId: menu.id }, tab);
  const popupResult = await new Promise((respond) => {
    const message = { type: "send-page", url: click.pageUrl };
    assert.equal(handlers.message(message, { url: api.runtime.getURL("popup.html") }, respond), true);
  });
  assert.deepEqual(requests.map(({ shelf, item }) => [shelf, item]), [
    ["Work", { kind: "link", url: click.linkUrl }],
    ["Work", { kind: "image-url", url: click.srcUrl }],
    ["Work", { kind: "text", text: click.selectionText }],
    ["Work", { kind: "link", url: click.pageUrl }],
    ["Work", { kind: "link", url: click.pageUrl }],
  ]);
  assert.deepEqual(popupResult, { state: "saved", message: "Saved to Work." });
  assert.deepEqual(toasts, captures.map(([documentToken]) => [popupResult, { documentToken, anchor, viewport }]));
  assert.deepEqual(notifications, []);
  await handlers.contextMenu({ ...click, srcUrl: undefined, menuItemId: menus[1].id }, tab);
  assert.equal(requests.length, 5);
  assert.equal(toasts.at(-1)[0].state, "error");
  assert.deepEqual(notifications, []);

  const video = {
    menuItemId: menus[0].id, mediaType: "video", srcUrl: "https://example.org/clip.webm",
    pageUrl: click.pageUrl, linkUrl: videoLink,
  };
  await handlers.contextMenu(video, tab);
  assert.deepEqual(requests.at(-1).item, { kind: "link", url: videoLink });
  assert.equal(requests.length, 6);
  assert.deepEqual(toasts.at(-1)[0], popupResult);
  toastAvailable = false;
  await handlers.contextMenu({ ...click, menuItemId: menus[0].id }, tab);
  assert.equal(requests.length, 7);
  assert.equal(toasts.length, 6);
  assert.deepEqual(notifications, []);
});

test("a stale shelf remains visible instead of silently resetting the preference", () => {
  assert.deepEqual(shelfChoices(["Main Shelf", "Notes"], "Work"), [
    { value: "", label: "Main Shelf (default)" },
    { value: "Notes", label: "Notes" },
    { value: "Work", label: "Work (unavailable)", disabled: true },
  ]);
});

test("fullscreen content suppresses the in-page toast", (context) => {
  globalThis.document = {
    documentElement: {},
    fullscreenElement: {},
    createElement: () => assert.fail("A fullscreen toast would be hidden."),
  };
  context.after(() => {
    delete globalThis.document;
    delete globalThis.pantrySendFeedback;
  });
  assert.equal(captureToastPlacement("document", null, { frameId: 0 }), null);
});

test("the toast enters and exits beside its right-click point", async (context) => {
  const listeners = new Map();
  const animations = [];
  const finished = Promise.withResolvers();
  const timers = [];
  const reducedMotion = { matches: true };
  const toastBounds = { width: 220, height: 53 };
  const createElement = () => ({
    isConnected: true,
    children: [],
    get childElementCount() { return this.children.length; },
    style: { setProperty(name, value) { this[name] = value; } },
    append(child) {
      child.parent = this;
      this.children.push(child);
    },
    remove() {
      this.isConnected = false;
      this.parent.children = this.parent.children.filter((child) => child !== this);
    },
    attachShadow() { return this; },
    animate(keyframes, timing) {
      animations.push({ keyframes, timing });
      return { finished: finished.promise };
    },
    setAttribute() {},
    getBoundingClientRect() {
      if (this.id === "pantry-send-feedback") return { left: -globalThis.scrollX, top: -globalThis.scrollY };
      return toastBounds;
    },
  });
  const page = { ...createElement(), clientWidth: 640, clientHeight: 480 };
  const pageUrl = "https://example.org/page";
  globalThis.document = {
    documentElement: page,
    createElement,
    addEventListener: (name, listener) => listeners.set(name, listener),
  };
  globalThis.location = { href: pageUrl };
  globalThis.scrollX = 0;
  globalThis.scrollY = 320;
  globalThis.matchMedia = (query) => {
    assert.equal(query, "(prefers-reduced-motion: reduce)");
    return reducedMotion;
  };
  context.mock.method(globalThis, "setTimeout", (callback, duration) => {
    timers.push({ callback, duration });
    return timers.length;
  });
  context.after(() => {
    delete globalThis.document;
    delete globalThis.location;
    delete globalThis.scrollX;
    delete globalThis.scrollY;
    delete globalThis.matchMedia;
    delete globalThis.pantrySendFeedback;
  });

  const saved = { state: "saved", message: "Saved to Work." };
  const point = { isTrusted: true, clientX: 630, clientY: 465, pageX: 630, pageY: 785 };
  const first = captureToastPlacement("first", pageUrl, { frameId: 0 });
  assert.equal(first.documentToken, "first");
  assert.equal(first.anchor, null);
  assert.deepEqual(page.children, []);
  assert.equal(renderToast({ state: "error", message: "Couldn’t save." }, first), true);
  assert.equal(animations.length, 0);
  assert.deepEqual(timers.map(({ duration }) => duration), [2000]);
  reducedMotion.matches = false;
  listeners.get("contextmenu")?.(point);
  const edge = captureToastPlacement("edge", pageUrl, { frameId: 0 });
  globalThis.scrollY = 400;
  listeners.get("contextmenu")?.({ isTrusted: true, pageX: 70, pageY: 460 });
  assert.equal(renderToast(saved, edge), true);
  assert.deepEqual(animations, [{
    keyframes: [
      { opacity: 0, transform: "translateY(8px)", easing: "ease-out" },
      { opacity: 1, transform: "translateY(0px)", offset: 220 / 2000 },
      { opacity: 1, transform: "translateY(0px)", offset: 1780 / 2000, easing: "ease-out" },
      { opacity: 0, transform: "translateY(-8px)" },
    ],
    timing: { duration: 2000, fill: "forwards" },
  }]);
  const host = page.children[0];
  assert.equal(host.style.position, "absolute");
  const stack = host.children.at(-1);
  assert.match(stack.children[0].style.font, /\b18px\b/);
  assert.match(stack.children[0].style.border, /^1px solid /);
  const left = Number.parseFloat(stack.style.left);
  const top = Number.parseFloat(stack.style.top);
  const { width, height } = toastBounds;
  assert.ok(left >= 0 && left + width <= point.pageX && left + width + 20 >= point.pageX);
  assert.ok(top >= 320 && top + height <= point.pageY && top + height + 20 >= point.pageY);

  assert.equal(page.children[0].children.length, 2);
  finished.resolve();
  await finished.promise;
  assert.equal(page.children[0].children.length, 1);
  timers[0].callback();
  assert.deepEqual(page.children, []);

  delete globalThis.pantrySendFeedback;
  captureToastPlacement("new-document", pageUrl, { frameId: 0 });
  assert.equal(renderToast(saved, edge), false);
  assert.equal(animations.length, 1);
});

test("incompatible hosts, queued acknowledgements and lost replies never trigger retries", async () => {
  const requests = [];
  const api = {
    storage: { local: { get: async () => ({ shelf: "Work" }) } },
    runtime: {
      getURL: (path) => path,
      sendNativeMessage: async (host, request) => {
        requests.push({ host, request });
        if (requests.length === 1) return { version: 2, status: "error", code: "incompatible-version" };
        if (requests.length === 2) return { version: 1, status: "queued" };
        throw new Error("Native host has exited.");
      },
    },
  };

  const rejected = await sendToPantry(api, "text", "Hello");
  assert.equal(rejected.state, "error");
  assert.match(rejected.message, /update pantry/i);
  assert.deepEqual(requests, [{
    host: "ing.ovenl.pantry",
    request: { version: 2, operation: "import", shelf: "Work", item: { kind: "text", text: "Hello" } },
  }]);

  const unconfirmed = await sendToPantry(api, "text", "Hello");
  assert.equal(unconfirmed.state, "error");
  assert.equal(requests.length, 2);

  const uncertain = await sendToPantry(api, "image-url", image.srcUrl);
  assert.equal(requests.length, 3);
  assert.equal(uncertain.state, "error");
  assert.match(uncertain.message, /check.*shelf.*before retrying/i);
  assert.doesNotMatch(uncertain.message, /example\.org/);
});

test("the toolbar popup opens with an empty send status", async (context) => {
  const handlers = new Map();
  const elements = new Map(["#shelf", "#status", "#retry", "#send-page", "#send-status"].map((id) => [id, {
    textContent: "",
    addEventListener: (event, handler) => handlers.set(`${id}:${event}`, handler),
    replaceChildren() {},
  }]));
  const url = "https://example.org/page#part";
  const messages = [];
  let reply;
  let tabUnavailable = false;
  globalThis.document = { querySelector: (id) => elements.get(id) };
  globalThis.Option = class {};
  globalThis.chrome = {
    storage: {
      local: { get: async () => ({}) },
      session: { get: async () => ({ "send-status:7": { state: "saved", message: "Saved to Main Shelf." } }) },
    },
    windows: { getCurrent: async () => ({ id: 7 }) },
    tabs: {
      query: async (query) => {
        assert.deepEqual(query, { active: true, currentWindow: true });
        if (tabUnavailable) throw new Error("Tab unavailable");
        return [{ url, windowId: 7 }];
      },
    },
    runtime: {
      sendNativeMessage: async () => ({ version: 2, status: "ok", shelves: [] }),
      sendMessage: async (message) => {
        messages.push(message);
        if (messages.length === 1) return new Promise((resolve) => { reply = resolve; });
        throw new Error("The message port closed before a response was received.");
      },
    },
  };
  context.after(() => {
    delete globalThis.document;
    delete globalThis.Option;
    delete globalThis.chrome;
  });
  await import("../browser-extension/extension/popup.mjs");
  await new Promise(setImmediate);
  const sendPage = handlers.get("#send-page:click");
  const sendStatus = elements.get("#send-status");

  assert.equal(sendStatus.textContent, "");
  const pending = sendPage();
  assert.equal(sendStatus.textContent, "Sending to Pantry…");
  await new Promise(setImmediate);
  assert.deepEqual(messages, [{ type: "send-page", url }]);
  reply({ state: "saved", message: "Saved to Work." });
  await pending;
  assert.equal(sendStatus.textContent, "Saved to Work.");

  await sendPage();
  assert.match(sendStatus.textContent, /check.*shelf.*before retrying/i);

  tabUnavailable = true;
  await sendPage();
  assert.equal(messages.length, 2);
  assert.match(sendStatus.textContent, /page context menu/);

  const reopenedStatus = { textContent: "" };
  elements.set("#send-status", reopenedStatus);
  await import("../browser-extension/extension/popup.mjs?reopened");
  await new Promise(setImmediate);
  assert.equal(reopenedStatus.textContent, "");
});

test("both browser packages contain the same runtime and browser-specific entry points", (context) => {
  const output = mkdtempSync(join(tmpdir(), "pantry-extensions-"));
  context.after(() => rmSync(output, { recursive: true, force: true }));
  const build = new URL("../browser-extension/build.py", import.meta.url);
  execFileSync("python3", [build.pathname, "--out", output]);
  const read = (browser, path) => readFileSync(join(output, browser, path), "utf8");
  const firefox = JSON.parse(read("firefox", "manifest.json"));
  const chrome = JSON.parse(read("chrome", "manifest.json"));
  assert.equal(firefox.browser_specific_settings.gecko.id, "send_to_pantry@ovenl.ing");
  assert.equal(firefox.browser_specific_settings.gecko.strict_min_version, "140.0");
  assert.deepEqual(firefox.browser_specific_settings.gecko.data_collection_permissions.required, ["websiteContent"]);
  assert.equal(firefox.background.scripts[0], chrome.background.service_worker);
  assert.equal(read("firefox", firefox.background.scripts[0]), read("chrome", chrome.background.service_worker));
  assert.equal(read("firefox", firefox.action.default_popup), read("chrome", chrome.action.default_popup));
  assert.match(read("chrome", chrome.action.default_popup), /<button[^>]*>Send page to Pantry<\/button>/);
  assert.equal(firefox.page_action, undefined);
  assert.equal(chrome.page_action, undefined);
  assert.deepEqual(chrome.permissions, ["contextMenus", "nativeMessaging", "storage", "activeTab", "scripting"]);
  assert.deepEqual(firefox.permissions, ["menus", "nativeMessaging", "storage", "activeTab", "scripting"]);
  assert.equal(read("firefox", "toast.mjs"), read("chrome", "toast.mjs"));
});

test("a native executable that cannot start points to setup", async () => {
  const api = {
    storage: { local: { get: async () => ({}) } },
    runtime: {
      getURL: (path) => path,
      sendNativeMessage: async () => { throw new Error("Failed to start native messaging host."); },
    },
  };
  const result = await sendToPantry(api, "text", "Hello");
  assert.equal(result.state, "error");
  assert.match(result.message, /pantry-browser-host install/);
});

test("known save and cancellation errors explain what happened", async () => {
  for (const [code, expected] of [
    ["save-failed", /capacity.*disk space/i],
    ["cancelled", /stopped.*before saving/i],
    ["unavailable", /open pantry/i],
  ]) {
    const api = {
      storage: { local: { get: async () => ({}) } },
      runtime: { sendNativeMessage: async () => ({ version: 2, status: "error", code }) },
    };
    const result = await sendToPantry(api, "text", "Hello");
    assert.equal(result.state, "error");
    assert.match(result.message, expected);
    assert.doesNotMatch(result.message, /install/i);
  }
});

test("large selections fail before they are sent to the browser host", () => {
  assert.throws(() => importRequest("text", "é".repeat(5 * 1024 * 1024), null), { message: "too-large" });
  assert.throws(() => importRequest("text", "\x00".repeat(3 * 1024 * 1024), null), { message: "too-large" });
});

test("image transfers pace chunks by acknowledgement and never replay a lost save", async () => {
  const { transferImage } = await import("../browser-extension/extension/image.mjs");
  const events = () => ({
    addListener(fn) { this.listener = fn; },
    removeListener() { delete this.listener; },
    fire(value) { this.listener?.(value); },
  });
  for (const lost of [false, true]) {
    const chunks = [];
    const onConnect = events();
    const port = () => ({ onMessage: events(), onDisconnect: events(), disconnect() {} });
    const content = port();
    const native = port();
    const size = 393217;
    const api = {
      scripting: { async executeScript({ args }) {
        onConnect.fire({ ...content, name: args[0], sender: { tab: { id: 3 }, frameId: 1 } });
        content.onMessage.fire({ size });
        return [{ result: { connected: true } }];
      } },
      runtime: { onConnect, connectNative: () => native },
    };
    content.postMessage = offset => content.onMessage.fire("chunk-" + offset);
    native.postMessage = value => {
      chunks.push(value);
      if (chunks.length < 3) native.onMessage.fire({ offset: (chunks.length - 1) * 393216 });
      else if (lost) native.onDisconnect.fire();
      else native.onMessage.fire({ saved: true });
    };
    const pending = transferImage(api, "test", { srcUrl: "blob:https://example.org/image", frameId: 1 },
      { id: 3 }, (size, url) => ({ size, url }));
    if (lost) await assert.rejects(pending, /uncertain-result/);
    else assert.deepEqual(await pending, { saved: true });
    assert.deepEqual(chunks, [{ size, url: null }, "chunk-0", "chunk-393216"]);
    assert.equal(onConnect.listener, undefined);
  }
});
