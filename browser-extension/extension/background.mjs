import { sendToPantry } from "./shared.mjs";
import { captureToastPlacement, renderToast } from "./toast.mjs";

const api = globalThis.browser ?? globalThis.chrome;
const menus = api.menus ?? api.contextMenus;
const menuActions = [
  { id: "send-link", title: "Send link to Pantry", contexts: ["link"], kind: "link", field: "linkUrl" },
  { id: "send-image", title: "Send image to Pantry", contexts: ["image"], kind: "image-url", field: "srcUrl" },
  { id: "send-selection", title: "Send selection to Pantry", contexts: ["selection"], kind: "text", field: "selectionText" },
  { id: "send-page", title: "Send page to Pantry", contexts: ["page"], kind: "link", field: "pageUrl" },
];

api.runtime.onInstalled.addListener(async () => {
  try {
    await menus.removeAll();
    for (const { id, title, contexts } of menuActions) {
      menus.create({ id, title, contexts }, () => {
        if (api.runtime.lastError) console.error("Couldn’t register a Send to Pantry command.");
      });
    }
  } catch {
    console.error("Couldn’t update the Send to Pantry menu.");
  }
});

menus.onClicked.addListener(async (info, tab) => {
  const action = menuActions.find(({ id }) => info.menuItemId === id);
  if (!action) return;
  const mediaUrl = /^(https?|blob):/i.test(info.srcUrl ?? "") ? info.srcUrl : null;
  const linkUrl = /^https?:/i.test(info.linkUrl ?? "") ? info.linkUrl : null;
  const click = {
    frameId: info.frameId ?? 0,
    targetElementId: info.targetElementId ?? null,
    selection: action.kind === "text",
    mediaType: mediaUrl ? info.mediaType ?? "image" : null,
    targetUrl: mediaUrl ?? linkUrl,
  };
  const tabId = tab?.id;
  const pageUrl = tab?.url ?? info.pageUrl ?? null;
  const placement = runPageScript(tabId, captureToastPlacement, [crypto.randomUUID(), pageUrl, click]);
  const result = await sendToPantry(api, action.kind, info[action.field], info, tab);
  const target = await placement;
  if (target) await runPageScript(tabId, renderToast, [result, target]);
});

api.runtime.onMessage.addListener((message, sender, respond) => {
  if (message?.type !== "send-page" || sender.url !== api.runtime.getURL("popup.html")) return;
  void sendToPantry(api, "link", message.url).then(respond);
  return true;
});

async function runPageScript(tabId, func, args) {
  if (!Number.isInteger(tabId) || tabId < 0) return null;
  try {
    const [injection] = await api.scripting.executeScript({
      target: { tabId, frameIds: [0] },
      injectImmediately: true,
      func,
      args,
    });
    return injection?.result ?? null;
  } catch {
    return null;
  }
}
