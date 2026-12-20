# Local View

Share a desktop with one other computer over a trusted IPv4 LAN. Both modes are built into the same app. There is no microphone input, account, cloud service, FFmpeg or GStreamer runtime dependency.

## Quick start

1. On the viewing computer, select **Receive** and **Start Receiving**. The player opens in a separate window. Allow inbound UDP 5004 (media) and UDP 5006 (discovery) from your private network. **Play audio** is on by default.
2. On the sharing computer, select **Send** and choose a receiver from the scrollable list. **Share Screen** starts a video-only stream. To include system audio, open the arrow next to it and choose **Share Screen with audio**. Both actions are disabled until you select a receiver.
3. On Wayland, choose a monitor in the system dialog. On Windows, choose a monitor above Share Screen before starting. The primary monitor is selected by default.
4. To enter fullscreen, use the button in the GTK window header or the bottom-right corner of the Windows player. Move the pointer to reveal the Windows button. F11 and a double-click on the video toggle fullscreen on both platforms. Esc exits fullscreen.
5. Press **Stop** on the sender to end sharing. Closing the player stops reception only. Each use of the main **Share Screen** button starts without audio.

The player shows **Waiting for sender** and the receiver name when idle or after two seconds without a decoded frame. It stays open for the next stream. Smaller windows use CPU-side Lanczos3 filtering at the display's pixel resolution.

While the sender is idle it broadcasts a short Local View query every two seconds. Ready receivers on the same IPv4 broadcast network reply with their computer name. Busy receivers stop replying. A device disappears after seven seconds without a reply. Discovery requires UDP broadcast between the two devices. If the list stays empty, check the firewall and Wi-Fi client isolation.

The stream is unencrypted and unauthenticated. The receiver accepts one private, link-local or loopback IPv4 sender at a time. Restrict access to trusted devices. There is no delivery confirmation. A standalone player such as VLC does not respond to Local View discovery. The built-in receiver expects Local View's own transport stream layout.

## Requirements

- A Vulkan driver with H.264 video **encode** support on the sender and **decode** support on the receiver. Check for `VK_KHR_video_encode_h264` or `VK_KHR_video_decode_h264` in `vulkaninfo`. The driver must support the requested video profile and resolution. No software fallback.
- Windows 10 1903+ or Windows 11 with XAML Islands. Use a float32 WASAPI output device for audio.
- Linux x86-64 release built on Ubuntu 24.04. Install GTK 4, PipeWire, the Vulkan loader and your GPU driver. Use a working Wayland ScreenCast portal for your desktop. The portal must expose CPU-readable BGRx, BGRA, RGBx or RGBA buffers. DMA-BUF-only sources are not supported. The same executable loads `libadwaita-1.so.0` at startup if available and otherwise uses GTK 4.
- For the Linux archive, extract with `tar -xzf local-view-x86_64.tar.gz` and run `./local-view`. For a directly copied binary, run `chmod +x local-view` first.

## Building

Use current stable Rust, CMake and native C/C++ tools. Opus is compiled into the application. The Rust application uses a small C adapter for PipeWire SPA macros and callbacks on Linux.

On Ubuntu 24.04 with a configured desktop session

```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libvulkan1
cargo build --release --locked
```

On Windows install either Visual Studio C++ build tools and Windows SDK for MSVC or MinGW-w64 with GCC, G++, windres and mingw32-make for Windows GNU. The repository's `.cargo/config.toml` selects the MinGW generator and compiler specifically for x86_64-pc-windows-gnu. Keep the .cargo directory when copying the project.

Run from the project directory on either platform

```sh
cargo run
```

If an older failed MinGW build left an MSYS or Clang CMake cache, run `cargo clean -p opusic-sys --profile dev` once before retrying.

## Media and tests

Vulkan Video handles H.264 encoding and decoding. Desktop capture and NV12 conversion use system memory. The target is 30 fps, 6 Mbit/s average, 10 Mbit/s peak, and one IDR every 30 frames. Video and optional stereo Opus at 48 kHz share MPEG-TS in RTP payload type 33. Packet loss can interrupt video until the next keyframe. There is no retransmission or adaptive bitrate.

- `cargo test --release --locked` checks local address validation, discovery over UDP loopback, duplicate replies and expiry.
- `cargo test --release --locked native_roundtrip -- --ignored` tests synthetic 1080p video and audio through Vulkan Video, RTP loopback and the built-in decoder without accessing the desktop or sound hardware.
- `cargo test --release --locked -- --include-ignored` also tests joining mid-stream with a separate FFmpeg decoder. Only this extra test requires the ffmpeg command.
- Set `LOCAL_VIEW_CHECK_UI=1` for a hidden UI startup check. Unset it for normal use.
