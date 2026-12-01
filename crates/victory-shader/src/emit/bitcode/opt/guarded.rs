//! A predicated register write keeps its old value for inactive lanes. If
//! every use of a register reaches the same lane's select on that predicate,
//! the intervening arithmetic can read the chosen arm directly. Folded wave64
//! shaders have two independent chains of these writes.

use super::{Attr, Bin, Cast, Module, Op, Term, V, for_each_operand, map_operands, resolve};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Demand {
    Unseen,
    Always,
    When(V, bool),
}

fn demand(uses: &mut [Demand], value: V, when: Demand) {
    if let V::Inst(i) = value {
        let prior = &mut uses[i as usize];
        if *prior == Demand::Unseen {
            *prior = when;
        } else if *prior != when {
            *prior = Demand::Always;
        }
    }
}

impl Module {
    /// Only operations with a defined, lane-local result for all inputs can
    /// pass demand through to an operand. An address or a wave operand may
    /// be observed even if this lane discards the result.
    fn passes_lane_demand(&self, op: &Op) -> bool {
        match op {
            Op::Bin(Bin::Add | Bin::Sub | Bin::Mul | Bin::And | Bin::Or | Bin::Xor, ..)
            | Op::Cast(Cast::Bitcast | Cast::Trunc | Cast::SExt | Cast::ZExt | Cast::SiToFp | Cast::UiToFp, _)
            | Op::Cmp(..) | Op::Extract(..) => true,
            Op::Call(f, _) => {
                let f = &self.funcs[*f as usize];
                f.attr == Some(Attr::ReadNone) && f.name.strip_prefix("dx.op.")
                    .is_some_and(Self::is_speculatable_pure_call)
            }
            _ => false,
        }
    }

    pub(super) fn simplify_guarded_registers(&mut self) {
        let mut defined = vec![usize::MAX; self.insts.len()];
        let mut uses = vec![Demand::Unseen; self.insts.len()];
        for (b, block) in self.blocks.iter().enumerate() {
            for &i in &block.body {
                defined[i as usize] = b;
            }
        }
        // A successor (including a loop backedge) can run with a different
        // predicate. Keep the full register for every use outside its block.
        for (b, block) in self.blocks.iter().enumerate() {
            for &i in &block.phis {
                for_each_operand(&self.insts[i as usize].op, |v| demand(&mut uses, v, Demand::Always));
            }
            if let Some(Term::CondBr(c, ..)) = block.term {
                demand(&mut uses, c, Demand::Always);
            }
            for &i in &block.body {
                for_each_operand(&self.insts[i as usize].op, |v| {
                    if let V::Inst(n) = v && defined[n as usize] != b {
                        demand(&mut uses, v, Demand::Always);
                    }
                });
            }
        }
        let mut replaced = vec![None; self.insts.len()];
        for b in 0..self.blocks.len() {
            let mut changed = false;
            for &i in self.blocks[b].body.iter().rev() {
                let op = &self.insts[i as usize].op;
                let when = match uses[i as usize] {
                    Demand::Unseen => Demand::Always,
                    seen => seen,
                };
                if let Op::Select(c, yes, no) = *op {
                    if let Demand::When(guard, taken) = when && guard == c {
                        let chosen = if taken { yes } else { no };
                        replaced[i as usize] = Some(chosen);
                        demand(&mut uses, chosen, when);
                        changed = true;
                    } else {
                        demand(&mut uses, c, when);
                        demand(&mut uses, yes, Demand::When(c, true));
                        demand(&mut uses, no, Demand::When(c, false));
                    }
                } else {
                    let inputs = if self.passes_lane_demand(op) { when } else { Demand::Always };
                    for_each_operand(op, |v| demand(&mut uses, v, inputs));
                }
            }
            if changed {
                self.blocks[b].body.retain(|&i| replaced[i as usize].is_none());
                for &i in &self.blocks[b].body {
                    map_operands(&mut self.insts[i as usize].op, |v| resolve(&replaced, v));
                }
            }
        }
    }
}
