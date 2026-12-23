# Local View

Share screen and system audio between two computers on a LAN. Small(<2MB) portable executable on Windows and Linux (Wayland).

Low latency, suitable even for video playback on good LAN.

## Usage

1. On the viewing computer, choose **Receive → Start Receiving**.
2. (Windows) Pick the monitor before sharing
3. On the sender, select the receiver and choose **Share Screen**. For sound, use the arrow next to the button and choose **Share Screen with audio**.
4. (Linux) Pick the monitor in the Wayland prompt

F11 or double-click toggles fullscreen. Esc exits fullscreen.

Select **Virtual Display** before sharing to extend your desktop onto the receiver. On Wayland, this requires ScreenCast portal support; some compositors keep a fixed resolution. On Windows x64 or ARM64(man, who are you??), approve the UAC prompt for each session. Windows keeps the signed driver package, but the virtual device lasts only for the session. Stop any existing active Virtual Display Driver adapter first.

## Security and network

Before sharing, compare the eight-digit code below the receiver name with the code after its IP address on the sender. If they differ, do not share. Traffic is encrypted using Noise NK (X25519, ChaCha20-Poly1305, BLAKE2s). Any local sender can connect to an available receiver. Restarting the receiver generates a new key and requires reselecting it.

Local View searches IPv4 subnets including virtual adapters every two seconds. If broadcast is unavailable (for example over a VPN), enter the receiver's IPv4 address in **Send**. Direct search runs automatically alongside discovery until you clear the field. Select the matching receiver and verify its code as usual.

Allow UDP 5006 for discovery and UDP 5004 for streaming and feedback. Both peers must use private, link-local, loopback or shared (100.64.0.0/10) IPv4 addresses. Only allow trusted peers through your firewall, especially on shared networks.
Compatible versions use features supported by both versions.

### Windows audio capture

In **Send**, choose **Audio output to capture** before starting **Share Screen with audio**. **System default** uses the default playback device at the start of capture. To capture a specific output, pick the one playing your audio. This does not reroute sound or change Windows settings. Restart Local View to refresh the list after connecting a device.

### Windows audio diagnostics

Launch `.\local-view.exe --audio-debug` on each computer to log device names, stream errors and one-second audio statistics to `%TEMP%\local-view-audio-<PID>.log`. Each stage reports blocks/peak: `0/0` means no data, while a positive count with zero peak means silence. `underruns` counts sender packets with insufficient captured samples. No audio samples are saved. Close the app to stop logging; launch normally to disable diagnostics.

## Video

Local View tries **AV1 → H.265 (HEVC) → H.264** by default. Change `VIDEO_CODEC_PRIORITY` in [config.rs](src/config.rs) and rebuild the sender to change the order. The selected codec appears in the sender's status line.

Hardware encoding and decoding are required; there is no software video fallback. Vulkan Video is tried first where implemented, with Media Foundation on Windows and VA-API on Linux as fallbacks. AV1 decoding on Linux requires a compatible Vulkan Video driver. Windows N editions may need the Media Feature Pack, and HEVC or AV1 may require a Windows video extension. Actual support depends on the hardware, drivers and resolution.

## Build

Install stable Rust, CMake and a C++ toolchain. On Windows use MSVC(don't you dare install it) with the Windows SDK or MinGW-w64 with GCC, G++, windres and mingw32-make.

Windows builds use PowerShell(oh god) to fetch and verify Virtual Display Driver ([x64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/24.12.24), [ARM64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)) and embed it in the EXE. The first virtual session uses Windows tar.exe to unpack it offline. See the [driver license](VirtualDisplayDriver.LICENSE).

On Ubuntu 24.04 with PipeWire and a working ScreenCast portal, install the build dependencies. Adwaita is optional.

(Ubuntu just as usual example, *i use arch btw*, but i don't remember which garbage i already installed, so i just tested & built it on fresh wsl)

```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libva2 libva-drm2
```

Run `cargo run --release` from the project directory. Ports, timeouts and video settings are in [config.rs](src/config.rs).

## AI Disclosure
This project was almost fully written by AI, because I don't wanna waste my time on this small utility. But I reviewed code & chose every piece of the stack carefully, so I think it is well made.

## Linux desktop icon

When run directly, the portable app creates a temporary launcher and icon under `$XDG_DATA_HOME` (normally `~/.local/share`) for GNOME. They are removed on normal exit; after a crash they may remain until the next normal exit.

For a permanent launcher, run `./local-view --install`. This copies the executable to `com.eennou.LocalView/local-view` under the same data directory.

## License

Copyright © 2026 Eennou. Licensed under the [GNU General Public License v3.0](LICENSE). Third-party components may have their own licenses.
