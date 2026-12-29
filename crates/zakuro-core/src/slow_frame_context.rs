//! What a slow frame's report says of the game. docs/slow-frames.md explains the fields.

use std::fmt::Write as _;

use crate::{aim_mouse, System};

impl System {
    /// The game's place and its threads as a JSON object. It reads the game's memory and changes nothing.
    pub fn slow_frame_context(&mut self) -> String {
        let mut out = String::from("{");
        match aim_mouse::debug_tool::current_stage(self) {
            // as players count chapters
            Some(stage) => _ = write!(out, "\"chapter\":{},\"part\":{}", stage.chapter + 1, stage.part),
            None => out.push_str("\"chapter\":null,\"part\":null"),
        }
        let battle = self.aim_mouse.as_ref().is_some_and(|mouse| mouse.in_battle(self.frames));
        let step = self.variable_step.as_ref().map_or("null".to_owned(), |state| format!("{:.4}", state.step));
        let _ = write!(
            out,
            ",\"battle\":{battle},\"frame\":{},\"cycle\":{},\"refresh_cycles\":{},\"step\":{step},\"pc\":\"0x{:08X}\",\"lr\":\"0x{:08X}\"",
            self.frames, self.cpu.cycles, self.cycles_per_frame, self.cpu.regs[15], self.cpu.regs[14]
        );
        let _ = write!(
            out,
            ",\"interpreted\":{},\"recompiled\":{},\"command_lists\":{},\"draws\":{},\"threads\":[",
            self.interpreted_instructions, self.recompiled_instructions, self.gpu.command_lists, self.gpu.draw_calls
        );
        let current = self.kernel.current_thread;
        let mut comma = "";
        for thread in self.kernel.threads.iter().filter(|thread| thread.status != crate::kernel::thread::ThreadStatus::Dead) {
            // the running thread's registers are the CPU's, its context is from when it last stopped
            let pc = if current == Some(thread.id) { self.cpu.regs[15] } else { thread.context.regs[15] };
            let name: String = thread.name.chars().filter(|c| !c.is_control() && !matches!(c, '"' | '\\')).collect();
            let _ = write!(
                out,
                "{comma}{{\"name\":\"{name}\",\"priority\":{},\"status\":\"{:?}\",\"pc\":\"0x{pc:08X}\"}}",
                thread.priority, thread.status
            );
            comma = ",";
        }
        out.push_str("]}");
        out
    }
}
