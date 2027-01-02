//! Writes of a JSON codec that are made together.
//!
//! A codec writes an object with a call for its start, for each key, for each
//! value and for its end. What those of a block write is known when it is
//! compiled, except the values, so one call writes them all from a table.
//!
//! The writes wait for the last one of their group. What may come between them
//! neither collects, nor changes a `String`, nor leaves the block, so the values
//! are still what they were, and nothing could have seen the document before.

use std::collections::{HashMap, HashSet};

use zirk_ir as ir;
use zirk_runtime_core::json_text::{RecordPart, RecordValue, Text};

use super::places::Places;

/// The most parts of one group, whose values wait in the frame.
const MOST_PARTS: usize = 32;

pub(super) struct Record {
    pub(super) writer: ir::Operand,
    pub(super) parts: Vec<Part>,
}

/// A text, and the value that goes after it.
#[derive(Default)]
pub(super) struct Part {
    pub(super) text: String,
    pub(super) fixed: RecordPart,
    pub(super) value: Option<ir::Operand>,
}

/// The groups of one block, by the position of their last write.
#[derive(Default)]
pub(super) struct Records {
    last: HashMap<usize, Record>,
    /// Every write of a group.
    grouped: HashSet<usize>,
}

impl Records {
    /// What replaces the instruction at `position`, if it is part of a group:
    /// nothing until the last one.
    pub(super) fn at(&self, position: usize) -> Option<Option<&Record>> {
        self.grouped
            .contains(&position)
            .then(|| self.last.get(&position))
    }

    /// `literals` are the results that are static data, as
    /// [`super::read_only_literals`] tells.
    pub(super) fn of(
        block: &ir::Block,
        strings: &[String],
        literals: &HashSet<ir::ValueId>,
    ) -> Self {
        let mut records = Self::default();
        if !block.instructions.iter().any(is_write) {
            return records;
        }
        let used = used_values(block);
        let mut texts = HashMap::new();
        let mut places = Places::default();
        let mut group = Group::default();
        for (position, instruction) in block.instructions.iter().enumerate() {
            match &instruction.kind {
                ir::InstKind::JsonTape { op, operands }
                    if is_write(instruction)
                        && !instruction.result.is_some_and(|it| used.contains(&it)) =>
                {
                    let writer = places.number(operands[0]);
                    if group.writer.is_some_and(|(_, known)| known != writer) {
                        group.end(&mut records);
                    }
                    group.writer = Some((operands[0], writer));
                    let value = operands.get(1).copied();
                    let text = value.and_then(|value| texts.get(&value.0).copied());
                    let flag = value.and_then(|value| constant(block, value));
                    if !group.write(*op, value, text, flag) {
                        group.end(&mut records);
                        continue;
                    }
                    group.writes.push(position);
                    if group.parts.len() == MOST_PARTS && !group.unfinished {
                        group.end(&mut records);
                    }
                }
                ir::InstKind::Load(_) | ir::InstKind::Store(..) => places.pass(instruction),
                ir::InstKind::ConstString(id)
                    if instruction.result.is_some_and(|it| literals.contains(&it)) =>
                {
                    let result = instruction.result.expect("it was just looked at");
                    texts.insert(result, strings[id.0 as usize].as_str());
                }
                ir::InstKind::LoadField { .. }
                | ir::InstKind::IntCast(_)
                | ir::InstKind::FloatCast(_)
                | ir::InstKind::ConstInt(_)
                | ir::InstKind::ConstBool(_) => {}
                _ => {
                    places.pass(instruction);
                    group.end(&mut records);
                }
            }
        }
        group.end(&mut records);
        records
    }
}

fn is_write(instruction: &ir::Instruction) -> bool {
    use ir::JsonTapeOp as Op;
    matches!(
        instruction.kind,
        ir::InstKind::JsonTape {
            op: Op::WriteOpen
                | Op::WriteClose
                | Op::WriteKey
                | Op::WriteNull
                | Op::WriteBoolean
                | Op::WriteSigned
                | Op::WriteUnsigned
                | Op::WriteFloat
                | Op::WriteText,
            ..
        }
    )
}

/// The values that an instruction of the block or its end reads.
fn used_values(block: &ir::Block) -> HashSet<ir::ValueId> {
    let mut used = HashSet::new();
    for instruction in &block.instructions {
        for operand in instruction.kind.clone().operands_mut() {
            used.insert(operand.0);
        }
    }
    if let Some(
        ir::Terminator::Return(Some(value))
        | ir::Terminator::Branch {
            condition: value, ..
        }
        | ir::Terminator::UnionDispatch { value, .. },
    ) = &block.terminator
    {
        used.insert(value.0);
    }
    used
}

/// The Boolean that `value` always is, here through the local where a call left
/// its argument.
fn constant(block: &ir::Block, value: ir::Operand) -> Option<bool> {
    let made = |value: ir::Operand| {
        let found = block
            .instructions
            .iter()
            .position(|instruction| instruction.result == Some(value.0))?;
        Some((found, &block.instructions[found].kind))
    };
    let (mut position, mut kind) = made(value)?;
    loop {
        match kind {
            ir::InstKind::ConstBool(value) => return Some(*value),
            ir::InstKind::Load(slot) => {
                let before = block.instructions[..position].iter().rev();
                let stored = before.filter_map(|instruction| match instruction.kind {
                    ir::InstKind::Store(into, value) if into == *slot => Some(value),
                    _ => None,
                });
                (position, kind) = made(stored.into_iter().next()?)?;
            }
            _ => return None,
        }
    }
}

/// What was written last, which tells whether a comma goes next.
#[derive(Clone, Copy, Default, PartialEq)]
enum After {
    /// Something outside the group.
    #[default]
    Unknown,
    Start,
    Value,
}

#[derive(Default)]
struct Group {
    writer: Option<(ir::Operand, u32)>,
    parts: Vec<Part>,
    /// Whether the last part may take more text: it has no value yet.
    unfinished: bool,
    after: After,
    writes: Vec<usize>,
}

impl Group {
    /// The part whose text goes on, and the comma before a new item.
    fn next(&mut self, is_item: bool) -> &mut Part {
        if !self.unfinished {
            self.parts.push(Part::default());
            self.unfinished = true;
        }
        let part = self.parts.last_mut().expect("there is one now");
        if is_item {
            match self.after {
                After::Unknown => part.fixed.separates = 1,
                After::Value => part.text.push(','),
                After::Start => {}
            }
        }
        part
    }

    /// Adds a write. False, with nothing changed, if it cannot be in a group.
    fn write(
        &mut self,
        op: ir::JsonTapeOp,
        value: Option<ir::Operand>,
        text: Option<&str>,
        flag: Option<bool>,
    ) -> bool {
        use ir::JsonTapeOp as Op;
        if let Some(Part { fixed, .. }) = self.parts.last()
            && fixed.opens.max(fixed.closes) == u8::MAX
        {
            return false;
        }
        let kind = match op {
            Op::WriteOpen => {
                let Some(is_object) = flag else { return false };
                let part = self.next(true);
                part.text.push(if is_object { '{' } else { '[' });
                part.fixed.opens += 1;
                self.after = After::Start;
                return true;
            }
            Op::WriteClose => {
                let Some(is_object) = flag else { return false };
                // A part ends what it ends before it starts anything.
                if self.parts.last().is_some_and(|part| part.fixed.opens != 0) {
                    self.unfinished = false;
                }
                let part = self.next(false);
                part.text.push(if is_object { '}' } else { ']' });
                part.fixed.closes += 1;
                self.after = After::Value;
                return true;
            }
            Op::WriteKey => {
                let Some(name) = text else { return false };
                let mut key = Text::default();
                key.key(name);
                self.next(true).text.push_str(&key.finish());
                self.after = After::Start;
                return true;
            }
            Op::WriteNull => RecordValue::Null,
            Op::WriteBoolean => RecordValue::Boolean,
            Op::WriteSigned => RecordValue::Signed,
            Op::WriteUnsigned => RecordValue::Unsigned,
            Op::WriteFloat => RecordValue::Float,
            Op::WriteText => RecordValue::Text,
            _ => return false,
        };
        let part = self.next(true);
        part.fixed.value = kind as u8;
        part.value = value;
        self.unfinished = false;
        self.after = After::Value;
        true
    }

    /// Keeps what was gathered if it replaces more than one call.
    fn end(&mut self, records: &mut Records) {
        let group = std::mem::take(self);
        if let (Some((writer, _)), [_, .., last]) = (group.writer, &group.writes[..]) {
            records.grouped.extend(&group.writes);
            let parts = group.parts;
            records.last.insert(*last, Record { writer, parts });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ir::{InstKind, JsonTapeOp as Op};

    /// Builds the instructions of a block. The writer waits in the first local.
    #[derive(Default)]
    struct Code {
        instructions: Vec<ir::Instruction>,
        strings: Vec<String>,
    }

    impl Code {
        fn add(&mut self, kind: InstKind) -> ir::Operand {
            let value = ir::ValueId(self.instructions.len() as u32);
            self.instructions.push(ir::Instruction {
                result: Some(value),
                kind,
                ty: ir::IrType::Void,
                span: zirk_diagnostics::Span::new(0, 0),
            });
            ir::Operand(value)
        }

        fn write(&mut self, op: Op, value: Option<ir::Operand>) -> usize {
            let writer = self.add(InstKind::Load(ir::SlotId(0)));
            let operands = [Some(writer), value].into_iter().flatten().collect();
            self.add(InstKind::JsonTape { op, operands });
            self.instructions.len() - 1
        }

        /// As a call leaves its argument: in a local, from where it is read.
        fn edge(&mut self, op: Op) -> usize {
            let flag = self.add(InstKind::ConstBool(true));
            self.add(InstKind::Store(ir::SlotId(1), flag));
            let flag = self.add(InstKind::Load(ir::SlotId(1)));
            self.write(op, Some(flag))
        }

        fn key(&mut self, name: &str) -> usize {
            self.strings.push(name.into());
            let name = InstKind::ConstString(ir::StringId(self.strings.len() as u32 - 1));
            let name = self.add(name);
            self.write(Op::WriteKey, Some(name))
        }

        fn number(&mut self) -> usize {
            let number = self.add(InstKind::ConstInt(1));
            self.write(Op::WriteSigned, Some(number))
        }

        fn records(self) -> Records {
            let literals = (self.instructions.iter())
                .filter(|it| matches!(it.kind, InstKind::ConstString(_)))
                .filter_map(|it| it.result)
                .collect();
            let block = ir::Block {
                id: ir::BlockId(0),
                instructions: self.instructions,
                terminator: None,
            };
            Records::of(&block, &self.strings, &literals)
        }
    }

    fn texts(record: &Record) -> Vec<(&str, [u8; 4])> {
        let parts = record.parts.iter();
        parts
            .map(|part| {
                let fixed = part.fixed;
                let fixed = [fixed.separates, fixed.closes, fixed.opens, fixed.value];
                (part.text.as_str(), fixed)
            })
            .collect()
    }

    #[test]
    fn the_writes_of_a_plain_object_are_one() {
        let mut code = Code::default();
        let first = code.edge(Op::WriteOpen);
        code.key("id");
        code.number();
        code.key("a \"b\"");
        code.edge(Op::WriteOpen);
        code.edge(Op::WriteClose);
        code.key("none");
        code.write(Op::WriteNull, None);
        let last = code.edge(Op::WriteClose);
        let records = code.records();
        assert!(matches!(records.at(first), Some(None)));
        assert!(records.at(first - 1).is_none());
        let record = records.at(last).flatten().expect("one record");
        let signed = RecordValue::Signed as u8;
        assert_eq!(
            texts(record),
            [
                ("{\"id\":", [1, 0, 1, signed]),
                (",\"a \\\"b\\\"\":{", [0, 0, 1, 0]),
                ("},\"none\":", [0, 1, 0, RecordValue::Null as u8]),
                ("}", [0, 1, 0, 0]),
            ]
        );
    }

    #[test]
    fn nothing_joins_what_another_instruction_separates() {
        let mut code = Code::default();
        code.edge(Op::WriteOpen);
        let before = code.key("id");
        code.add(InstKind::SafepointPoll);
        let alone = code.number();
        code.add(InstKind::SafepointPoll);
        // Another writer, in the local of the first one.
        code.key("a");
        let of_the_first = code.number();
        let other = code.add(InstKind::ConstInt(0));
        code.add(InstKind::Store(ir::SlotId(0), other));
        code.key("b");
        let of_the_second = code.number();
        // A result that is read keeps its call.
        let read = code.number();
        code.add(InstKind::Keep(ir::Operand(ir::ValueId(read as u32))));
        let records = code.records();
        assert!(records.at(before).flatten().is_some());
        assert!(records.at(alone).is_none());
        for last in [of_the_first, of_the_second] {
            let record = records.at(last).flatten().expect("one for each writer");
            assert_eq!(record.parts.len(), 1);
        }
        assert!(records.at(read).is_none());
    }

    #[test]
    fn a_long_object_is_written_in_several_records() {
        let mut code = Code::default();
        code.edge(Op::WriteOpen);
        let mut last = 0;
        for _ in 0..MOST_PARTS + 1 {
            code.key("n");
            last = code.number();
        }
        let records = code.records();
        assert_eq!(records.last.len(), 2);
        let rest = records.at(last).flatten().expect("the rest");
        // A comma goes first if the document asks for it.
        assert_eq!(texts(rest), [("\"n\":", [1, 0, 0, 3])]);
    }
}
