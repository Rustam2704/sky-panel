// SPDX-License-Identifier: GPL-2.0-or-later
// A tablet device owned by the isolated KWin bench process.
#include <core/inputdevice.h>
#include <input.h>
#include <plugin.h>

#include <QDBusConnection>
#include <QDBusConnectionInterface>
#include <QPointF>

#include <algorithm>
#include <chrono>
#include <cmath>
#include <memory>

namespace {

bool benchOnly()
{
    const QByteArray run = qgetenv("PANEL_BENCH_DIR");
    const QByteArray runtime = qgetenv("XDG_RUNTIME_DIR");
    const QByteArray bus = qgetenv("DBUS_SESSION_BUS_ADDRESS");
    return run.startsWith("/tmp/panel-rust-bench-") && runtime == run + "/runtime"
        && bus.startsWith("unix:path=/tmp/") && !bus.contains(';')
        && !qgetenv("KWIN_BENCH_SCRIPT").isEmpty();
}

class Tablet final : public KWin::InputDevice
{
public:
    QString name() const override { return QStringLiteral("Sky bench pen"); }
    void *group() const override { return const_cast<Tablet *>(this); }
    bool isEnabled() const override { return enabled; }
    void setEnabled(bool value) override { enabled = value; }
    bool isKeyboard() const override { return false; }
    bool isPointer() const override { return false; }
    bool isTouchpad() const override { return false; }
    bool isTouch() const override { return false; }
    bool isTabletTool() const override { return true; }
    bool isTabletPad() const override { return false; }
    bool isTabletModeSwitch() const override { return false; }
    bool isLidSwitch() const override { return false; }

private:
    bool enabled = true;
};

class Tool final : public KWin::InputDeviceTabletTool
{
public:
    quint64 serialId() const override { return 0x534b5950454eULL; }
    quint64 uniqueId() const override { return 0x534b5950454eULL; }
    Type type() const override { return Pen; }
    QList<Capability> capabilities() const override { return {}; }
};

class PenPlugin final : public KWin::Plugin
{
    Q_OBJECT
    Q_CLASSINFO("D-Bus Interface", "org.sky.BenchPen")

public:
    PenPlugin()
    {
        if (!benchOnly() || !KWin::input()) {
            return;
        }
        auto bus = QDBusConnection::sessionBus();
        if (!bus.registerService(QStringLiteral("org.sky.BenchPen"))) {
            return;
        }
        if (!bus.registerObject(QStringLiteral("/"), this, QDBusConnection::ExportAllSlots)) {
            bus.unregisterService(QStringLiteral("org.sky.BenchPen"));
            return;
        }
        m_tablet = std::make_unique<Tablet>();
        m_tool = std::make_unique<Tool>();
        KWin::input()->addInputDevice(m_tablet.get());
        m_ready = true;
    }

    ~PenPlugin() override
    {
        if (m_ready) {
            KWin::input()->removeInputDevice(m_tablet.get());
            auto bus = QDBusConnection::sessionBus();
            bus.unregisterObject(QStringLiteral("/"));
            bus.unregisterService(QStringLiteral("org.sky.BenchPen"));
        }
    }

    bool ready() const { return m_ready; }

public Q_SLOTS:
    bool ProximityIn(double x, double y)
    {
        if (!valid(x, y) || m_near) return false;
        m_pos = {x, y};
        m_near = true;
        Q_EMIT m_tablet->tabletToolProximityEvent(m_pos, 0, 0, 0, 0, true, 0, m_tool.get(), stamp(), m_tablet.get());
        return true;
    }

    bool Move(double x, double y)
    {
        if (!valid(x, y) || !m_near) return false;
        m_pos = {x, y};
        Q_EMIT m_tablet->tabletToolAxisEvent(m_pos, m_down ? 1 : 0, 0, 0, 0, 0, m_down, 0, m_tool.get(), stamp(), m_tablet.get());
        return true;
    }

    bool TipDown(double x, double y)
    {
        if (!valid(x, y) || !m_near || m_down) return false;
        Move(x, y);
        m_down = true;
        Q_EMIT m_tablet->tabletToolTipEvent(m_pos, 1, 0, 0, 0, 0, true, 0, m_tool.get(), stamp(), m_tablet.get());
        return true;
    }

    bool TipUp(double x, double y)
    {
        if (!valid(x, y) || !m_near || !m_down) return false;
        Move(x, y);
        m_down = false;
        Q_EMIT m_tablet->tabletToolTipEvent(m_pos, 0, 0, 0, 0, 0, false, 0, m_tool.get(), stamp(), m_tablet.get());
        return true;
    }

    bool ProximityOut()
    {
        if (!m_ready || !m_near || m_down) return false;
        Q_EMIT m_tablet->tabletToolProximityEvent(m_pos, 0, 0, 0, 0, false, 0, m_tool.get(), stamp(), m_tablet.get());
        m_near = false;
        return true;
    }

private:
    bool valid(double x, double y) const { return m_ready && std::isfinite(x) && std::isfinite(y) && x >= 0 && y >= 0; }
    std::chrono::microseconds stamp()
    {
        const auto current = std::chrono::duration_cast<std::chrono::microseconds>(std::chrono::steady_clock::now().time_since_epoch());
        m_lastTime = std::max(current, m_lastTime + std::chrono::microseconds(1));
        return m_lastTime;
    }
    std::unique_ptr<Tablet> m_tablet;
    std::unique_ptr<Tool> m_tool;
    QPointF m_pos;
    bool m_ready = false;
    bool m_near = false;
    bool m_down = false;
    std::chrono::microseconds m_lastTime{0};
};

class PenFactory final : public KWin::PluginFactory
{
    Q_OBJECT
    Q_PLUGIN_METADATA(IID PluginFactory_iid FILE "metadata.json")
    Q_INTERFACES(KWin::PluginFactory)

public:
    std::unique_ptr<KWin::Plugin> create() const override
    {
        auto plugin = std::make_unique<PenPlugin>();
        return plugin->ready() ? std::move(plugin) : nullptr;
    }
};

} // namespace

#include "pen.moc"
