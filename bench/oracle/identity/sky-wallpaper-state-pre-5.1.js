// Loaded by sky-genmond for event driven visibility state. Normal windows and the Plasma panel together cover
// the physical wallpaper; fullscreen pauses the panel only on the output carrying its plasmashell dock.
function report() {
    const windows = workspace.windowList();
    const screens = workspace.screens || [];
    const dock = windows.find(w => {
        const cls = String(w.resourceClass);
        return w.dock && (cls === "org.kde.plasmashell" || cls === "plasmashell");
    });
    const panelOutput = dock && dock.output ? dock.output : (screens[0] || null);
    const panelGeometry = panelOutput ? panelOutput.geometry : null;

    const fullscreenOutputs = [];
    const outputs = screens.map(s => {
        const g = s.geometry;
        return {
            name: s.name,
            geometry: [g.x, g.y, g.width, g.height],
            fullscreen: false,
            rects: []
        };
    });

    for (const w of windows) try {
        if (w.deleted || w.minimized || w.hidden) continue;
        const cls = String(w.resourceClass);
        const panel = w.dock && (cls === "org.kde.plasmashell" || cls === "plasmashell");
        if (!w.normalWindow && !panel) continue;
        const g = w.frameGeometry;
        if (g.width <= 0 || g.height <= 0) continue;

        for (let i = 0; i < screens.length; i++) {
            const s = screens[i];
            const sg = s.geometry;
            const overlaps = g.x < sg.x + sg.width && g.x + g.width > sg.x
                          && g.y < sg.y + sg.height && g.y + g.height > sg.y;
            if (!overlaps) continue;

            if (!panel && w.desktops && w.desktops.length) {
                const curDesk = workspace.currentDesktopForScreen ? workspace.currentDesktopForScreen(s) : workspace.currentDesktop;
                if (curDesk && !w.desktops.includes(curDesk)) continue;
            }

            outputs[i].rects.push([g.x, g.y, g.width, g.height]);

            if (!panel && w.fullScreen) {
                const onScreen = (w.output && w.output.name === s.name) || (!w.output && overlaps);
                if (onScreen) {
                    outputs[i].fullscreen = true;
                    if (s.name && !fullscreenOutputs.includes(s.name)) {
                        fullscreenOutputs.push(s.name);
                    }
                }
            }
        }
    } catch (e) { console.warn("sky-wallpaper-state: " + e); }

    const dockOut = outputs.find(o => panelOutput && o.name === panelOutput.name) || outputs[0] || null;
    const rects = dockOut ? dockOut.rects : [];
    const fullscreen = dockOut ? dockOut.fullscreen : false;
    const screen = panelGeometry ? [panelGeometry.x, panelGeometry.y, panelGeometry.width, panelGeometry.height] : null;

    callDBus("org.sky.WallpaperState", "/SkyWallpaper", "org.sky.WallpaperState", "Set",
             JSON.stringify({
                 rects,
                 fullscreen,
                 fullscreen_outputs: fullscreenOutputs,
                 screen,
                 dock_output: panelOutput ? panelOutput.name : (dockOut ? dockOut.name : ""),
                 outputs
             }));
}
function watch(w) {
    for (const name of ["frameGeometryChanged", "minimizedChanged", "hiddenChanged", "fullScreenChanged", "desktopsChanged", "activitiesChanged"]) {
        if (w[name]) w[name].connect(report);
    }
}
workspace.windowAdded.connect(w => { watch(w); report(); });
workspace.windowRemoved.connect(report);
workspace.currentDesktopChanged.connect(report);
if (workspace.showingDesktopChanged) workspace.showingDesktopChanged.connect(report);
if (workspace.screensChanged) workspace.screensChanged.connect(report);
for (const w of workspace.windowList()) watch(w);
report();
