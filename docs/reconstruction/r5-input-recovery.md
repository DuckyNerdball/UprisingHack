# R5 input recovery in the developer preview

Deterministic input-recovery audit, fixes, and 100-cycle stress tests for `kiu/tools/kiutrace/src/controls.rs`, kept separate from the reload patch and without modifying `play.rs`, renderer files, or the shipping frontend.

## Defects found and fixed in `controls.rs`

1. **Pre-blur fractional wheel delta survived `Controls::release()`:**
   - **Before:** `Controls::release_mouse()` zeroed `self.wheel = 0.0`, but `Controls::release()` did not. A partial wheel scroll (`LineDelta(0.0, 0.5)`) accumulated before focus loss stayed in `self.wheel` and combined with a post-focus `0.5` scroll to fire an unexpected D-pad tap.
   - **Fix:** Reset `self.wheel = 0.0` in `Controls::release()`.
   - **Regression test:** `controls::tests::focus_loss_clears_held_inputs_wheel_and_touch_and_allows_fresh_press`.
2. **Mouse-originated queued actions survived `Controls::release_mouse()`:**
   - **Before:** `self.started` stored untagged `Vec<Action>`, so calling `release_mouse()` after `button(MouseButton::Right, true)` (`Action::UsePower`) left `Action::UsePower` queued in `self.started` and fired it on the next `Controls::next()`.
   - **Fix:** Tag queued actions with their `Source` (`started: Vec<(Source, Action)>`) so `release_mouse()` removes `Source::Mouse(_)` and `Source::Wheel(_)` entries while preserving held keyboard inputs and keyboard-originated actions (such as `KeyCode::ControlLeft` -> `Action::Dodge`).
   - **Regression test:** `controls::tests::mouse_release_preserves_keyboard_and_drops_mouse_actions`.
3. **Hardware polling isolation for deterministic tests:**
   - **Change:** Wrapped `gamepads: Option<Gamepads>` (`Controls::new()` unchanged with `Some(Gamepads::new(...))`; `#[cfg(test)] Controls::without_gamepads()` uses `None`) so deterministic recovery tests run 100 cycles without SDL3 hardware polling, a connected controller, or game data.

## Test coverage (`cargo test --locked --profile iter -p kiutrace`)

Run from `kiu/`:

- **Result:** **54 passed, 0 failed** (up from 51; 3 new tests in `controls::tests`):
  - `focus_loss_clears_held_inputs_wheel_and_touch_and_allows_fresh_press`: multi-input hold (`KeyW`, `KeyD`, `ShiftLeft`, `ControlLeft`, `MouseButton::Left`, `MouseButton::Right`), queued wheel notch + fractional delta (`1.0` + `0.5`), bottom-screen drag -> focus loss -> next two `next()` samples are `InputState::default()`, fractional wheel residue cleared, fresh press works once after focus returns.
  - `mouse_release_preserves_keyboard_and_drops_mouse_actions`: mouse-only release drops mouse buttons, wheel notches, fractional wheel delta, and mouse-started `Action::UsePower` while preserving held keyboard movement (`KeyW`) and keyboard-started `Action::Dodge` across the next two samples.
  - `context_changes_consecutive_releases_and_hundred_cycle_recovery`: repeats 100 cycles without hardware polling, covering focus loss with two consecutive `release()` calls, mouse-only release with two consecutive `release_mouse()` calls, `Gameplay` <-> `Screens` context changes (verifying queued wheel notches drop outside battle), and clean two-sample recovery after each release.
  - Existing `the_ports_bindings_play_the_game` (virtual SDL3 gamepad + focus gating) continues to pass.

## Open window event routing items (`play.rs`)

1. **`WindowEvent::KeyboardInput` is not gated by `self.controls.focused`:**
   - **Event sequence:** `WindowEvent::Focused(false)` -> stray `WindowEvent::KeyboardInput(KeyCode::KeyW, Pressed)` while unfocused -> `next()`.
   - **Observed in `play.rs`:** `MouseInput` guards on `if self.controls.focused`, but `KeyboardInput` does not, so a key press arriving during an unfocused race can enter `self.controls` until the next `Focused(false)`.
   - **Expected:** Ignore key presses (while still allowing key releases) when `!self.controls.focused`.
2. **Escape capture-release ordering:**
   - **Event sequence:** Mouse captured -> `WindowEvent::KeyboardInput(KeyCode::Escape, Pressed)`.
   - **Observed in `play.rs`:** `self.controls.key(KeyCode::Escape, true)` runs before `self.press(events, KeyCode::Escape)` calls `self.capture(false)` -> `release_mouse()`. If Escape is ever bound in `ActionBindings`, it would pass to `self.controls` before window-hotkey interception.
   - **Expected:** Intercept window-owned keys (`Escape`, `Tab`, `B`, `M`) before forwarding to `self.controls` (or document that they stay unbound).

## Cases still requiring real hardware

- OS/compositor cursor grab (`CursorGrabMode::Locked` / `Confined`) and focus-loss delivery under Wayland/X11 when Alt-Tabbing or clicking another window mid-drag.
- Physical gamepad disconnect/reconnect mid-battle and real gyro sensor drift/zeroing across focus loss.
- Live manual mouse aim + bottom-screen touch transitions in the developer window.
