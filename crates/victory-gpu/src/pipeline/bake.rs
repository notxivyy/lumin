//! A decoration draw writes an atlas that can be sampled for the rest of the scene.
//! Its shader entry point is present even in the title's loose pipeline containers.
//! The same vertex transform can serve other draws, so classify the producer itself.
use victory_shader::{Container, FourCC};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Pass {
    Blend,
    Project,
}

pub(super) fn pass(stage: &str, bytes: &[u8]) -> Option<Pass> {
    if !matches!(stage, "pixel" | "mesh") {
        return None;
    }
    let container = Container::parse(bytes).ok()?;
    let name = entry_name(container.part(FourCC::PSV0)?.data)?;
    match stage {
        "pixel" if name.starts_with(b"PS_DecorationBlend_") => Some(Pass::Blend),
        "pixel" if name.starts_with(b"PS_BakeDecorations_") => Some(Pass::Project),
        "mesh" if name.starts_with(b"MSNC_VS_BakeDecorations_") => Some(Pass::Project),
        _ => None,
    }
}

/// PSVRuntimeInfo3 adds the entry-name offset at byte 48 of the runtime info.
/// Its string table follows the variable-length resource binding records.
fn entry_name(psv: &[u8]) -> Option<&[u8]> {
    fn word(bytes: &[u8]) -> Option<usize> {
        Some(u32::from_le_bytes(*bytes.first_chunk()?) as usize)
    }
    let (info, rest) = psv.get(4..)?.split_at_checked(word(psv)?)?;
    let offset = word(info.get(48..)?)?;
    let count = word(rest)?;
    let mut rest = rest.get(4..)?;
    if count != 0 {
        let stride = word(rest)?;
        if stride < 16 {
            return None;
        }
        rest = rest.get(4..)?.get(count.checked_mul(stride)?..)?;
    }
    let strings = rest.get(4..)?.get(..word(rest)?)?;
    let name = strings.get(offset..)?;
    name.get(..name.iter().position(|&b| b == 0)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn example(stage: &str, name: &[u8], bindings: u32) -> Option<Pass> {
        let mut psv = 52u32.to_le_bytes().to_vec();
        psv.resize(56, 0);
        let other = b"PS_DecorationBlend_unused\0";
        psv[52..56].copy_from_slice(&(other.len() as u32).to_le_bytes());
        psv.extend(bindings.to_le_bytes());
        if bindings != 0 {
            psv.extend(24u32.to_le_bytes());
            psv.resize(psv.len() + 24 * bindings as usize, 0);
        }
        psv.extend(((other.len() + name.len()) as u32).to_le_bytes());
        psv.extend(other);
        psv.extend(name);
        pass(stage, &victory_shader::dxbc::build(&[(FourCC::PSV0, &psv)]))
    }

    #[test]
    fn only_the_declared_stage_and_entry_select_a_bake() {
        assert_eq!(example("pixel", b"PS_DecorationBlend_example\0", 3), Some(Pass::Blend));
        assert_eq!(example("mesh", b"MSNC_VS_BakeDecorations_example\0", 0), Some(Pass::Project));
        assert_eq!(example("pixel", b"PS_BakeDecorations_example\0", 1), Some(Pass::Project));
        assert_eq!(example("pixel", b"PS_Other\0", 0), None);
        assert_eq!(example("vertex", b"PS_DecorationBlend_example\0", 1), None);
        assert_eq!(example("pixel", b"PS_DecorationBlend_example", 1), None);
        assert_eq!(entry_name(&[255; 64]), None);
    }
}
