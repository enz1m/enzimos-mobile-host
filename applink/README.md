# App Link

Your phone's Android apps in windows on a Linux PC on the same Wi-Fi. Each app runs on its own
virtual display on the phone, sized like its PC window: resize the window and the phone re-renders
the app at the new size (it re-lays out like a desktop / tablet app). Video is H.264 from the
phone's hardware encoder, decoded with VA-API on the PC when available.

## Use it

1. Phone: Settings → Connected Devices → App Link → turn on "Apps on your computer". The page
   shows the phone's address and a pairing code ("New code" makes another and unpairs every PC).
2. PC: `tools/applink/install.sh` once (builds the enzUI app in `desktop/`, puts `enzim-applink` in
   `~/.local/bin` and "App Link" in the app menu), then open App Link. It finds the phone on the
   network; type the pairing code once.
3. Click an app. In its window:
   - left click / drag = touch, scroll wheel / touchpad = scroll, right click = Back
   - typing goes to the app; Ctrl, Alt and arrows / Enter / Backspace work as keys
   - Ctrl+= / Ctrl+- / Ctrl+0 (or the title bar's zoom buttons): the app's UI bigger / smaller /
     back (remembered per app); the title bar's ← is Back
   - F11 (or the title bar button): full screen. Closing the window closes the app on the phone.
   - `enzim-applink --open Calculator` opens an app directly (label or package/activity).

The PC app is an enzUI app (`desktop/`, Rust; built against the enzUI / iced forks in `../forks`).
Video: with VA-API (`gst-plugin-va`) frames stay on the GPU (vah264dec → vapostproc → a DMA-BUF the
window samples in place through enzui-external-image); otherwise `avdec_h264` (`gst-libav`) on the
CPU. Settings: `~/.config/enzim-applink.json`.

## How it works

- Phone: `AppStream.java`, a root `app_process` started by the compositor when the setting is on
  (`set_app_link` bridge command). TCP and UDP port 47870. Protocol: see the class comment.
- Each window = one connection = one `VirtualDisplay` (trusted, secure: FLAG_SECURE apps render)
  feeding a MediaCodec encoder; resize = new encoder, the display resized onto it, old encoder closed.
- Security: a 6-digit pairing code on every request; five wrong codes lock it for a minute. The
  stream itself is not encrypted: use it on a network you trust.

## Test

`tools/dev/applink_server.sh` (re)starts the phone side by hand. `ENZ_APPLINK_SHOT=<dir> enzim-applink`
(picker) or `… --open <package/activity>` (an app window) runs a short self-test and saves the
window's own contents as raw RGBA (`<name>-<w>x<h>.rgba`; open, typed "12+30", zoomed), then quits.
`ENZ_APPLINK_CPU=1` forces CPU decoding.
