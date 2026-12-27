# R5: drawing to a window

`kiu-renderer` can show its pictures in a window, straight from the GPU. The port does not use it yet.

## Result

The `window` example shows the original scene of the [benchmark](r5-frame-cost.md) in a real window, with the picture at 1418x851:

| | between frames, p50 / p95 |
| --- | ---: |
| with vsync, on a 60 Hz display | 16.69 / 16.72 ms |
| without | 0.87 / 0.90 ms |

Measured on an AMD Radeon RX 6600 in a hidden KWin desktop of its own, so not yet on a monitor. This is not to be set against the benchmark's times: that checks each picture between frames, which leaves the GPU idle and probably at a lower speed.

## Using it

- `UnlitRenderer::for_window` takes anything with a `raw-window-handle` 0.6 window in an `Arc`, such as `winit`'s. It keeps the window until it is dropped, which must be before the event loop ends.
- `present_eye` draws an Eye and shows it at a `Place`, in pixels of the window. The rest is black. `Place::fit` gives the largest place in the middle with a picture's shape. A layout such as Dual Screen Mode's can give any other, also one partly outside.
- `resize_window` tells it the window's new size, and `resize` the picture's. They are separate: a picture can be smaller than its place, and is then stretched with filtering.
- `draw_beside` draws a second snapshot, such as the bottom screen, as large as its place, and shows it over the first. It does not wait for that: the GPU draws it before the picture that `present_eye` puts it on.
- `show_beside` adds a finished picture at a place of its own, over the drawn one, such as the bottom screen.
- `PresentedFrame::shown` is `false` if the window is minimized or takes no picture for 100 ms.
- `render_eye` still reads pictures back, on a renderer with a window too.

## How it works

- The scene, filter and overlays are drawn to the renderer's own image as before, and then copied to the window's with a blit. Colors are not converted: the window has a plain 8-bit format, which shows the game's numbers as they are.
- `present_eye` waits for the frame before, not for its own, so that the game can go on while the GPU draws. One frame is under way at most, and the picture beside it, which has its own command buffer, fence, buffers and descriptor sets. `resize`, `render_eye`, `draw_beside` and `finish` wait for them first. `reclaim_retired` waits for the frame, and for the picture beside only if it has a mesh or texture to destroy. So does drawing that replaces one. `last_fence` is the last frame that is done.
- With vsync, `present_eye` waits for the display. Without it, the mode is the first the system has of mailbox, immediate and vsync.
- The swapchain is made again when the window's size changes or the system says that it does not fit.

## Checks

- Eight tests, five of them with a surface that nobody sees (`VK_EXT_headless_surface`): place, clipping, color order, sizes, no room, and what is kept while a frame is under way.
- `window --check --resize` reads back what the window gets and compares every pixel with `render_eye`. 60 frames through four sizes are right on Wayland and on X11.
- All 16 pictures of the eight game captures are the same as before, byte for byte.
- 13 of 15 deliberate errors were refused. The other two are the black clear and the barrier before the CPU reads a buffer. Vulkan asks for both, but this driver gives the same picture without them.

## Not done

- **Both screens drawn in one window.** The second is a finished picture, not a scene.
- **The port's own window**, which has other things drawn in it with another device.
- Looking around with the mouse, the V key and a minimized window were not tried by hand.
- Vulkan's validation layer is not installed here, so it checked nothing.

## Reproduce

From the repository:

```sh
cargo run --release --locked -p kiu-renderer --example window
```

Drag to look around, press V for vsync, and Escape to close. `--frames 300`, `--no-vsync`, `--check` and `--resize` change what it does. With `--check` the scene stays still.
