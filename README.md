# enzimOS mobile host

<table>
  <tr>
    <td align="center"><a href="docs/screenshots/home.webp"><img src="docs/screenshots/home.webp" width="200" alt="The enzimOS phone shell shown full screen by the compositor app"></a><br><sub>The Linux shell on Android</sub></td>
    <td align="center"><a href="docs/screenshots/android-app.webp"><img src="docs/screenshots/android-app.webp" width="200" alt="Android's Calculator running in its own frame on enzimOS Phone"></a><br><sub>An Android app in its own frame</sub></td>
  </tr>
</table>

The Android side of enzimOS on Android phones:

- `android/`: CompositorApp, a full-screen Android app whose Rust core is a
  [Smithay](https://github.com/enz1m/enzim-smithay) Wayland compositor. It shows the Linux shell and
  apps, and bridges Android's hardware and services (touch, display, calls, SMS, notifications,
  Wi-Fi, Bluetooth, sensors) to the [phone shell](https://github.com/enz1m/enzimos-mobile-shell).
- `magisk_module/`: the Magisk module (boot service, SELinux rules, the app as a privileged app).
- `bootanim/`: the boot animation.
- `applink/`: App Link, the desktop client that shows the phone's apps on a computer.
- `tests/`: the MMS PDU test (`tests/test_mms_pdu.sh`).

Build with the Android SDK + NDK 27 (`local.properties`: `sdk.dir=`, `ndk.dir=`) and `cargo-ndk`;
`./gradlew assembleDebug` builds the APK. To build, install and develop, use the workspace that
[enzimos-mobile-installer](https://github.com/enz1m/enzimos-mobile-installer) sets up
(`tools/dev/build_app.sh`, `tools/dev/deploy_app.sh`).

The compositor pins the `enzimos-mobile` branch of our Smithay fork in
`android/src/main/rust/Cargo.toml`.

Licensed under the [MIT License](LICENSE).

## Community

Questions, ideas or something to show? Join the [enzimOS forum](https://forum.enzim.dev).
