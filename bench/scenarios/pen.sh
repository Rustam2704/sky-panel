# pen: is there ANY isolated tablet/pen injection path in the bench? Records the evidence; SKIP (77) = «готового не нашёл»,
# so plan rows 1.5 pen stay 5.8 live rows and are never claimed as «parity proven».
SCENARIO_OUTPUTS=1 SCENARIO_SIZE=1440x900
run_scenario() {
    local xml="$repo/tools/spectre/fake-input/fake-input.xml" found=0
    # server side (KWin 6.8.2 src/backends/fakeinput/fakeinputbackend.cpp, s_version 6): requests authenticate pointer_motion button axis
    # touch_down/motion/up/cancel/frame pointer_motion_absolute keyboard_key keyboard_keysym destroy; FakeInputDevice::isTabletTool() == false
    echo "PEN_FAKE_INPUT_TABLET_REQUESTS=$(grep -ci 'tablet\|stylus\|pen' "$xml" || :)  (requests of org_kde_kwin_fake_input: $(grep -o '<request name="[a-z_]*"' "$xml" | cut -d'"' -f2 | tr '\n' ' '))"
    echo "PEN_DEV_UINPUT_INSIDE_BENCH=$([[ -e /dev/uinput ]] && echo present || echo absent)  (kwin-bench mounts a minimal /dev; /dev/uinput on the host is root:input and the user is not in group input)"
    echo "PEN_GLOBAL_zwp_tablet_manager_v2=$(wayland-info -i zwp_tablet_manager_v2 2>&1 | grep -c 'interface: .zwp_tablet_manager_v2')"
    local devs
    devs=$(qdbus6 org.kde.KWin /org/kde/KWin/InputDevice org.kde.KWin.InputDeviceManager.devicesSysNames 2>&1 | head -2 | tr '\n' ' ')
    echo "PEN_KWIN_INPUT_DEVICE_LIST=${devs}"
    grep -qi 'tablet\|stylus' <<<"$devs" && found=1
    if [[ $found == 1 ]]; then echo 'PEN_PATH=a tablet device exists in the bench: a stylus injector may be possible, needs a probe'; return 1; fi
    echo 'PEN_PATH=«готового не нашёл»: fake_input has no tablet requests, the bench KWin has no libinput devices at all (virtual backend; /org/kde/KWin/InputDevice absent) and no tablet device, uinput would create a HOST-wide device (live KWin would see it): not used'
    return 77
}
