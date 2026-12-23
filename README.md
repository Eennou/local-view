# Local View

Share monitor and system audio between two computers on a trusted LAN. Small portable executable on Windows and Linux (Wayland).

## Usage

1. On the viewing computer, choose **Receive → Start Receiving**.
2. (Windows) Pick the monitor before sharing
3. On the sender, select the receiver and choose **Share Screen**. For sound, use the arrow next to the button and choose **Share Screen with audio**.
4. (Linux) Pick the monitor in the Wayland prompt

F11 or double-click toggles fullscreen. Esc exits fullscreen.

On Wayland, check **Virtual Display** before sharing to request an extended desktop from the ScreenCast portal. This requires portal support. Local View requests the viewer size up to 3840 × 2160 (also in portrait). View limit is configurable in [config.rs](src/config.rs). Some compositors keep a fixed resolution.

On Windows x64 or ARM64(man, who are you??), select **Virtual Display** to extend your desktop onto the receiver. Approve the UAC prompt for each virtual session. Windows keeps the signed driver package, while the virtual device lasts only for the session. The sender selects the closest supported mode after the viewer stops resizing. An existing active Virtual Display Driver adapter must be stopped first.

Closing the player or pressing **Stop** tells the sender to stop. If you close the player while offline, stop sharing on the sender too.

## Encryption

**Start Receiving** creates a temporary receiver key. Compare the eight digits below the receiver name with the code after its IP address on the sender before sharing. All senders see the same code until you stop receiving. If the codes differ, do not share.

Local View uses Noise NK (X25519, ChaCha20-Poly1305, BLAKE2s). Video, audio and control messages are encrypted and checked for tampering and replay. Reconnects use the selected receiver's full public key. Stopping and restarting the receiver generates a new key and requires reselecting it.

Use a trusted LAN. Discovery exposes the device name, version and public key. The short code offers limited protection against deliberate impersonation. Any local sender can connect to an available receiver.

## Video and compatibility

Allow UDP 5006 for discovery and UDP 5004 for streaming and feedback. The protocol version comes from the package version in [Cargo.toml](Cargo.toml). The first version is **1.0.0**.

- **Major** must match. Receivers with a different major appear as incompatible and cannot be used for sharing.
- **Minor** adds backward-compatible features. Both devices use the lower minor, so 1.3.2 and 1.1.7 can use features through 1.1.
- **Patch** covers compatible fixes and has no effect on feature availability.

Discovery advertises the version for display and preliminary compatibility checks. Each connection and reconnect exchanges both versions inside the Noise handshake as three big-endian `u16` values. The resulting feature set applies to that channel. Audio, video and control packets carry no version field.

For a new optional feature, declare its first supported minor in [wire/version.rs](src/wire/version.rs) and check `channel.supports(Feature::...)` on both send and receive paths. Keep the existing packet format for older peers. Check hardware capabilities separately.

By default, Local View tries **AV1 → H.265 (HEVC) → H.264** in that order to favor compression efficiency at the configured bitrate. Change `VIDEO_CODEC_PRIORITY` in [config.rs](src/config.rs) and rebuild the sender to use a different order. Latency and frame rate depend on the driver, hardware, capture path and network. The sender shows the selected codec in its status line.

For each codec, Local View tries Vulkan Video first where implemented. If initialization or processing fails it can retry with the platform backend. The sender opens one hardware encoder at the captured resolution and offers that format. The receiver checks its decoder and confirms the same format and dimensions before streaming starts. A failed encoder or decoder moves negotiation to the next candidate. If none works, sharing stops with an error. There is no software video fallback.

| Platform | Hardware encoder candidates | Hardware decoder candidates |
| --- | --- | --- |
| Windows | AV1, H.265, H.264 | AV1, H.265, H.264 |
| Linux | AV1, H.265, H.264 | AV1, H.265, H.264 |

These are runtime candidates for progressive 8-bit 4:2:0 video (NV12). Only the sender needs an encoder and only the viewer needs a decoder. AV1 decoding on Linux requires a Vulkan Video driver that supports it; the VA-API fallback does not provide AV1 decoding.

- Vulkan Video uses the system Vulkan loader and GPU driver through `pixelforge`, without FFmpeg or wgpu. It supports H.264, H.265 and AV1 in both directions when the device and driver provide the corresponding profiles and queues. Vulkan is optional at runtime.
- The Windows fallback uses hardware Media Foundation encoders and compatible Media Foundation decoders with Direct3D 11/DXVA on the default adapter. Windows N editions may need the Media Feature Pack. HEVC and AV1 may require a working, licensed Windows video extension. An installed extension can still fail to activate.
- The Linux fallback uses VA-API with `libva`, `libva-drm`, an accessible DRM render node and a compatible driver such as `intel-media-driver` on recent Intel hardware. The current `kodecs-vaapi` release supports AV1 encoding only. Its decoder creates the final VA context when the first picture arrives.
- Hardware support can vary with resolution and alignment. On the available Windows GPU, Vulkan H.264 and H.265 encode/decode passed at 2560×1440, and AV1 decode passed at 320×240. This GPU does not provide Vulkan AV1 encoding, so that path still needs testing on supported hardware. Verify the selected codec, audio and frame delivery on your specific devices.

Local View uses a private UDP format. Each video frame carries an Annex B access unit for H.264/H.265 or a low-overhead AV1 temporal unit. Opus packets have their own sequence numbers. Each reconnect or resolution change negotiates a fresh stream. After video loss or decoder queue overflow, playback resumes at a keyframe with its configuration headers.

Video fragments can arrive out of order within the current frame. The sender spreads large frames over short bursts. A keyframe request reduces the Vulkan encoder's bitrate, with gradual recovery after quiet periods; platform fallback encoders retain their configured bitrate. Audio runs on a separate sender thread, starts after a short buffer, and uses Opus in-band FEC and concealment when packets are missing. Video does not currently have forward error correction or a timed cross-frame reordering window.

## Build

Install stable Rust, CMake and a C++ toolchain. On Windows use MSVC(don't you dare install it) with the Windows SDK or MinGW-w64 with GCC, G++, windres and mingw32-make.

Windows builds use PowerShell(oh god) to fetch Virtual Display Driver ([x64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/24.12.24), [ARM64](https://github.com/VirtualDrivers/Virtual-Display-Driver/releases/tag/26.12.3)) into Cargo's build directory, verify its SHA-256 and embed it in the EXE. The first virtual session uses Windows tar.exe to unpack it offline. See the [driver license](VirtualDisplayDriver.LICENSE).

On Ubuntu 24.04 with PipeWire and a working ScreenCast portal, install the build dependencies. Adwaita is optional.

(Ubuntu just as usual example, *i use arch btw*, but i don't remember which garbage i already installed, so i just tested & built it on fresh wsl)
```sh
sudo apt install build-essential cmake pkg-config libgtk-4-dev libpipewire-0.3-dev libva2 libva-drm2
```

Run `cargo run --release` from the project directory.

## Linux desktop icon

Run `./local-view` directly. For GNOME to display **Local View** in the dock and application switcher, the portable app creates two temporary files under `$XDG_DATA_HOME` (normally `~/.local/share`).

- `applications/com.eennou.LocalView.desktop`
- `icons/hicolor/512x512/apps/com.eennou.LocalView.png`

Local View removes these files on normal exit. After a crash or forced termination, they may remain until the next normal exit. GNOME may take a few seconds to refresh.

For a permanent launcher, run `./local-view --install`. This copies the executable to `com.eennou.LocalView/local-view` under the same data directory. While that installation exists, portable launches keep its launcher and icon in place.

Ports, timeouts and video settings are in [config.rs](src/config.rs).
