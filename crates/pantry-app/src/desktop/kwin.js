// Temporary KWin 6 native-window operations. Never activate windows or warp input.
function pantryWindow(query) {
    return workspace.windowList().find(function (window) {
        return window.managed && !window.deleted
            && window.pid === query.pid && window.resourceClass === "ing.ovenl.pantry"
            && window.caption === query.title
            && (!query.id || String(window.internalId) === query.id);
    });
}

function pantrySnapshot(query) {
    var screens = workspace.screens;
    var monitors = screens.map(function (screen, index) {
        var geometry = screen.geometry;
        var area = workspace.clientArea(KWin.MaximizeArea, screen, workspace.currentDesktop);
        // KWin has already applied output scale and rotation to these geometries.
        return {id: index, name: screen.name, x: Math.round(geometry.x), y: Math.round(geometry.y),
                width: Math.round(geometry.width), height: Math.round(geometry.height),
                scale: 1, transform: 0,
                reserved: [Math.max(0, Math.round(area.x - geometry.x)),
                           Math.max(0, Math.round(area.y - geometry.y)),
                           Math.max(0, Math.round(geometry.x + geometry.width - area.x - area.width)),
                           Math.max(0, Math.round(geometry.y + geometry.height - area.y - area.height))],
                focused: screen === workspace.activeScreen};
    });
    var window = pantryWindow(query);
    var client = null;
    if (window) {
        var geometry = window.frameGeometry;
        client = {id: String(window.internalId), pid: window.pid, app: window.resourceClass,
                  title: window.caption, managed: window.managed, deleted: window.deleted,
                  at: [Math.round(geometry.x), Math.round(geometry.y)],
                  size: [Math.round(geometry.width), Math.round(geometry.height)],
                  monitor: screens.indexOf(window.output)};
    }
    return {client: client, monitors: monitors};
}

function pantryConfigure(query) {
    var window = pantryWindow(query);
    var output = workspace.screens.find(function (screen) { return screen.name === query.monitor; });
    if (!window || !output) return false;
    window.keepAbove = true;
    window.onAllDesktops = true;
    window.noBorder = true;
    window.skipsCloseAnimation = true;
    if (window.output !== output) workspace.sendClientToScreen(window, output);
    if (query.at) {
        var geometry = window.frameGeometry;
        window.frameGeometry = {x: query.at[0], y: query.at[1],
                                width: geometry.width, height: geometry.height};
    }
    return true;
}
