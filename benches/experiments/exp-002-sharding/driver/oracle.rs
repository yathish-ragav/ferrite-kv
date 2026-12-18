use super::Fault;
use super::workload::{Dataset, KEY_COUNT};

const WORDS: usize = KEY_COUNT / u64::BITS as usize;

struct Variants(Box<[[u64; WORDS]; 2]>);

impl Default for Variants {
    fn default() -> Self {
        Self(Box::new([[0; WORDS]; 2]))
    }
}

impl Variants {
    fn record(&mut self, key: usize, variant: u8) {
        self.0[usize::from(variant - 1)][key / 64] |= 1 << (key % 64);
    }

    fn mask(&self, key: usize) -> u8 {
        let bit = key % 64;
        let word = key / 64;
        (((self.0[0][word] >> bit) & 1) | (((self.0[1][word] >> bit) & 1) << 1)) as u8
    }

    fn merge(&mut self, other: &Self) {
        for (target, source) in self.0.iter_mut().zip(other.0.iter()) {
            for (target, source) in target.iter_mut().zip(source) {
                *target |= source;
            }
        }
    }
}

#[derive(Default)]
pub struct Oracle {
    written: Variants,
    observed: Variants,
}

impl Oracle {
    pub fn acknowledge(&mut self, key: usize, variant: u8) {
        self.written.record(key, variant);
    }

    pub fn observe(
        &mut self,
        dataset: &Dataset,
        key: usize,
        value: &[u8],
        variants_allowed: bool,
    ) -> Result<(), Fault> {
        let variant = identify(dataset, key, value)?;
        if variant != 0 {
            if !variants_allowed {
                return Err(Fault::Error("variant_forbidden_in_phase"));
            }
            self.observed.record(key, variant);
        }
        Ok(())
    }

    pub fn merge(&mut self, other: &Self) {
        self.written.merge(&other.written);
        self.observed.merge(&other.observed);
    }

    pub fn reconcile(&self) -> Result<(), (Fault, usize)> {
        for key in 0..KEY_COUNT {
            if self.observed.mask(key) & !self.written.mask(key) != 0 {
                return Err((Fault::Error("observed_variant_without_acknowledgment"), key));
            }
        }
        Ok(())
    }

    pub fn verify_final(&self, dataset: &Dataset, key: usize, value: &[u8]) -> Result<(), Fault> {
        let variant = identify(dataset, key, value)?;
        let written = self.written.mask(key);
        let allowed = match variant {
            0 => written == 0,
            1 | 2 => written & (1 << (variant - 1)) != 0,
            _ => false,
        };
        if allowed {
            Ok(())
        } else {
            Err(Fault::Error("unexpected_final_variant"))
        }
    }
}

fn identify(dataset: &Dataset, key: usize, value: &[u8]) -> Result<u8, Fault> {
    let variant = value
        .get(8)
        .copied()
        .filter(|&variant| variant <= 2)
        .ok_or(Fault::Error("invalid_value_variant"))?;
    if value != dataset.value(key, variant) {
        return Err(Fault::Error("incorrect_value_bytes"));
    }
    Ok(variant)
}
