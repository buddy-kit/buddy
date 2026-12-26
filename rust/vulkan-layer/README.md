# Buddy Vulkan overlay

The layer, probe and desktop transport originate in [buddy-kit/mod-dota at b98f083](https://github.com/buddy-kit/mod-dota/tree/b98f083785b582437f4d49603424f56c62fadf24/rust).
The SDK retains the Dota loader name and overlay-wire protocol. Existing Dota installs can keep their own registration. Avoid registering another global layer with the same name.

On Linux, package buddy.json beside libdk2b_vulkan_layer.so in a private directory. Call buddy_vulkan_bridge::prepare_ravenswatch before spawning the game and use paint on the HUD thread. Use a private per-user endpoint. Keep a native fallback until Paint::Check succeeds. No registry or system loader configuration changes are required.

Run the GPU smoke test on an X11 Vulkan system from the workspace root.

```sh
cargo build --release -p dk2b-vulkan-layer --lib --examples
set -eu
d=$(mktemp -d)
trap 'rm -f "$d/buddy.json" "$d/libdk2b_vulkan_layer.so" "$d/endpoint.json" && rmdir "$d"' EXIT
cp rust/vulkan-layer/buddy.json target/release/libdk2b_vulkan_layer.so "$d/"
VK_ADD_IMPLICIT_LAYER_PATH="$d" BUDDY_VULKAN=1 DK2B_VULKAN_TEST=1 DK2B_VULKAN_ENDPOINT="$d/endpoint.json" target/release/examples/dk2b-vulkan-probe
```
