import { transferImage } from "./image.mjs";

const host = "ing.ovenl.pantry";
const version = 2;
const maxContentBytes = 8 * 1024 * 1024;
const maxRequestBytes = 16 * 1024 * 1024;
const encoder = new TextEncoder();

export const sendingMessage = "Sending to Pantry…";

function webUrl(value) {
  const url = typeof value === "string" && URL.parse(value);
  if (!url?.hostname || !["http:", "https:"].includes(url.protocol)) {
    throw new Error("unsupported-url");
  }
  return value;
}

export function importRequest(kind, content, shelf) {
  let item;
  if (kind === "text" && typeof content === "string" && content.length) {
    item = { kind, text: content };
  } else if (kind === "link" || kind === "image-url") {
    item = { kind, url: webUrl(content) };
  } else {
    throw new Error("invalid-request");
  }
  const request = { version, operation: "import", shelf, item };
  if (content.length > maxContentBytes || encoder.encode(content).length > maxContentBytes
      || encoder.encode(JSON.stringify(request)).length > maxRequestBytes) {
    throw new Error("too-large");
  }
  return request;
}

export function shelfChoices(shelves, selected) {
  const choices = [{ value: "", label: "Main Shelf (default)" }];
  for (const name of shelves) {
    if (name !== "Main Shelf") choices.push({ value: name, label: name });
  }
  if (selected && !shelves.includes(selected)) {
    choices.push({ value: selected, label: `${selected} (unavailable)`, disabled: true });
  }
  return choices;
}

export function errorMessage(error) {
  switch (error.message) {
    case "unsupported-url":
      return "Choose an HTTP or HTTPS page, link, or image.";
    case "missing-shelf":
      return "The destination shelf is missing. Open the Pantry toolbar popup and choose a shelf.";
    case "incompatible-version":
      return "Update Pantry and its browser extension, then restart the Pantry daemon.";
    case "busy":
      return "Pantry is busy. Wait for the current changes to finish and try again.";
    case "too-large":
      return "This request exceeds Pantry’s size limit.";
    case "image-failed":
      return "Pantry couldn’t download or read this image.";
    case "save-failed":
      return "Pantry couldn’t save this item. Check the shelf’s capacity and available disk space.";
    case "cancelled":
      return "Pantry stopped this send before saving. Try again.";
    case "uncertain-result":
      return "Pantry didn’t confirm the save. Check the destination shelf before retrying.";
    case "invalid-request":
      return "Pantry couldn’t read this item. Try a supported page, link, image, or text selection.";
    case "preference-unavailable":
      return "The destination setting couldn’t be read. Open the Pantry toolbar popup and try again.";
    case "unavailable":
      return "Pantry is unavailable. Open Pantry and try again.";
    default:
      return "Couldn’t connect to Pantry. Install or update Pantry, then run pantry-browser-host install.";
  }
}

async function nativeRequest(api, request) {
  const importing = request.operation === "import";
  let reply;
  try {
    reply = await api.runtime.sendNativeMessage(host, request);
  } catch (error) {
    const registrationError = /no such native application|host not found|failed to start native messaging host|access.*forbidden|does not have permission/i.test(error?.message);
    if (registrationError) throw new Error("host-unavailable");
    throw new Error(importing ? "uncertain-result" : "unavailable");
  }
  if (reply?.version === version && reply.status === "error") throw new Error(reply.code);
  return reply;
}

export async function listShelves(api) {
  const reply = await nativeRequest(api, { version, operation: "list-shelves" });
  if (reply?.version !== version || reply.status !== "ok"
      || !Array.isArray(reply.shelves) || !reply.shelves.every((name) => typeof name === "string")) {
    throw new Error("incompatible-version");
  }
  return reply.shelves;
}

export async function chosenShelf(api) {
  try {
    const { shelf } = await api.storage.local.get("shelf");
    return shelf ?? null;
  } catch {
    throw new Error("preference-unavailable");
  }
}

export async function sendToPantry(api, kind, content, info, tab) {
  try {
    const destination = await chosenShelf(api);
    let reply = null;
    if (kind === "image-url" && info) {
      reply = await transferImage(api, host, info, tab, (size, url) => ({
        version, operation: "import", shelf: destination, item: { kind: "image-bytes", size, url },
      }));
      if (reply?.status === "error") throw new Error(reply.code);
    }
    if (reply === null) reply = await nativeRequest(api, importRequest(kind, content, destination));
    const shelf = destination ?? "Main Shelf";
    if (reply?.version === version && reply.status === "saved") {
      return { state: "saved", message: `Saved to ${shelf}.` };
    }
    throw new Error("uncertain-result");
  } catch (error) {
    return { state: "error", message: errorMessage(error) };
  }
}
