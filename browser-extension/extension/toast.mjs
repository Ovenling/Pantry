// executeScript copies these functions into the tab's isolated world.
export function captureToastPlacement(documentToken, pageUrl, click) {
  const root = document.documentElement;
  if (!root || document.fullscreenElement || (pageUrl && location.href !== pageUrl)) return null;
  const viewportElement = document.compatMode === "BackCompat" ? document.body ?? root : root;
  const viewport = { x: scrollX, y: scrollY, width: viewportElement.clientWidth, height: viewportElement.clientHeight };

  let view = globalThis.pantrySendFeedback;
  if (!view) {
    // Keep the first token for this document so results can survive a long send safely.
    view = { documentToken, stacks: new Map() };
    globalThis.pantrySendFeedback = view;
    // The first menu command grants access after the right-click has happened.
    document.addEventListener("contextmenu", (event) => {
      if (event.isTrusted) {
        view.lastClick = {
          pageUrl: location.href,
          anchor: { x: event.pageX, y: event.pageY },
        };
      }
    }, { capture: true, passive: true });
  }

  function visibleCenter(rect) {
    const left = Math.max(0, rect.left);
    const top = Math.max(0, rect.top);
    const right = Math.min(viewport.width, rect.right);
    const bottom = Math.min(viewport.height, rect.bottom);
    if (right <= left || bottom <= top) return null;
    return { x: viewport.x + (left + right) / 2, y: viewport.y + (top + bottom) / 2 };
  }

  function clickAnchor() {
    const point = view.lastClick;
    view.lastClick = null;
    if (click?.frameId !== 0) return null;
    if (point?.pageUrl === location.href) return point.anchor;

    const selection = click.selection && document.getSelection();
    if (selection?.rangeCount && !selection.isCollapsed) {
      const anchor = visibleCenter(selection.getRangeAt(0).getBoundingClientRect());
      if (anchor) return anchor;
    }
    if (click.targetElementId != null) {
      const target = globalThis.browser?.menus?.getTargetElement(click.targetElementId);
      if (target && target !== root && target !== document.body) {
        const anchor = visibleCenter(target.getBoundingClientRect());
        if (anchor) return anchor;
      }
    }
    if (click.targetUrl) {
      const candidates = click.mediaType === "video" ? document.querySelectorAll("video")
        : click.mediaType === "image" ? document.images : document.links;
      for (const target of candidates) {
        const url = target.currentSrc || target.src || target.href;
        if (url === click.targetUrl) {
          const anchor = visibleCenter(target.getBoundingClientRect());
          if (anchor) return anchor;
        }
      }
    }
    return null;
  }

  return { documentToken: view.documentToken, anchor: clickAnchor(), viewport };
}

export function renderToast(feedback, { documentToken, anchor, viewport }) {
  const view = globalThis.pantrySendFeedback;
  const root = document.documentElement;
  if (!view || view.documentToken !== documentToken || !root || document.fullscreenElement) return false;

  function placeStack({ element, anchor, viewport }) {
    const { width, height } = element.getBoundingClientRect();
    const hostRect = view.host.getBoundingClientRect();
    const place = (point, size, start, limit) => {
      const gap = 12;
      const margin = 8;
      const max = limit - margin - size;
      if (point == null) return start + Math.max(margin, limit - size - 16);
      const after = point - start + gap;
      const before = point - start - gap - size;
      return start + Math.max(margin, Math.min(after <= max ? after : before, max));
    };
    element.style.left = `${place(anchor?.x, width, viewport.x, viewport.width) - (hostRect.left + scrollX)}px`;
    element.style.top = `${place(anchor?.y, height, viewport.y, viewport.height) - (hostRect.top + scrollY)}px`;
  }

  if (!view.host?.isConnected) {
    view.stacks.clear();
    const host = document.createElement("div");
    host.id = "pantry-send-feedback";
    for (const [name, value] of Object.entries({
      all: "initial",
      display: "block",
      position: "absolute",
      top: "0",
      left: "0",
      width: "0",
      height: "0",
      "z-index": "2147483647",
      "pointer-events": "none",
    })) {
      host.style.setProperty(name, value, "important");
    }
    view.shadow = host.attachShadow({ mode: "closed" });
    root.append(host);
    view.host = host;
  }

  const x = anchor?.x ?? viewport.x + viewport.width;
  const y = anchor?.y ?? viewport.y + viewport.height;
  const key = `${anchor ? "click" : "corner"},${Math.round(x / 16)},${Math.round(y / 16)}`;
  let stack = view.stacks.get(key);
  if (!stack) {
    const element = document.createElement("div");
    Object.assign(element.style, {
      display: "grid",
      gap: "10px",
      justifyItems: anchor ? "start" : "end",
      position: "absolute",
      width: "max-content",
      maxWidth: `min(28rem, ${Math.max(0, viewport.width - 32)}px)`,
    });
    view.shadow.append(element);
    stack = { element, anchor, viewport };
    view.stacks.set(key, stack);
  }

  const element = document.createElement("div");
  element.setAttribute("role", "status");
  Object.assign(element.style, {
    background: "#262126",
    color: "#fff8f2",
    font: "500 18px/1.4 system-ui, sans-serif",
    overflowWrap: "anywhere",
    padding: "13px 17px",
    border: "1px solid #786c75",
    borderRadius: "12px",
    boxShadow: "0 5px 20px #0005",
  });
  stack.element.append(element);
  element.textContent = feedback.message;
  placeStack(stack);
  const remove = () => {
    if (view.stacks.get(key) !== stack) return;
    element.remove();
    if (stack.element.childElementCount) {
      placeStack(stack);
      return;
    }
    stack.element.remove();
    view.stacks.delete(key);
    if (!view.stacks.size) view.host.remove();
  };
  const transition = 220;
  const hold = 1560;
  const duration = transition + hold + transition;
  if (matchMedia("(prefers-reduced-motion: reduce)").matches) {
    setTimeout(remove, duration);
  } else {
    const animation = element.animate([
      { opacity: 0, transform: "translateY(8px)", easing: "ease-out" },
      { opacity: 1, transform: "translateY(0px)", offset: transition / duration },
      { opacity: 1, transform: "translateY(0px)", offset: (transition + hold) / duration, easing: "ease-out" },
      { opacity: 0, transform: "translateY(-8px)" },
    ], { duration, fill: "forwards" });
    void animation.finished.then(remove, remove);
  }
  return true;
}
