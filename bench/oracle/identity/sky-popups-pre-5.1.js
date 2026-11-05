// Reports every window that is not an ordinary client, a panel or the desktop: popups of Plasma applets and layer-shell
// menus. sky-popupd publishes it on D-Bus (org.sky.PopupState /org/sky/Genmon/popup, property Json) for the panel indicators' "open" underline.
const closing = [];
function report() {
    const rows = [];
    for (const w of workspace.windowList()) try {
        if (w.normalWindow || w.desktopWindow || w.deleted || w.hidden || closing.indexOf(w) >= 0) continue;
        if (w.dock && String(w.resourceClass) === "org.kde.plasmashell") continue;   // the panel itself
        const g = w.frameGeometry;
        rows.push([String(w.resourceClass), String(w.caption), String(w.windowType), g.x, g.y, g.width, g.height]);
    } catch (e) { rows.push(["error", String(e)]); }
    callDBus("org.sky.PopupState", "/PopupState", "org.sky.PopupState", "Set", JSON.stringify(rows));
}
function watch(w) {
    if (!w.normalWindow) w.frameGeometryChanged.connect(report);   // an ordinary window's drag is not a popup event
    w.closed.connect(() => { closing.push(w); report(); });
    w.hiddenChanged.connect(() => {
        if (!w.hidden) { const i = closing.indexOf(w); if (i >= 0) closing.splice(i, 1); }
        report();
    });
}
workspace.windowAdded.connect(w => { watch(w); report(); });
workspace.windowRemoved.connect(w => { const i = closing.indexOf(w); if (i >= 0) closing.splice(i, 1); report(); });
for (const w of workspace.windowList()) watch(w);
report();
