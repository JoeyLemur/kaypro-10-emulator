//! WD1014 data check bytes and single-burst correction for Winchester sectors.

pub(super) const ECC_BYTES: usize = 4;
const POLYNOMIAL: u32 = 0x140a_0445;
const MAX_BURST_BITS: u32 = 5;

/// Compute the data field remainder in disk byte order, including the sync
/// and data address mark in the all-ones, MSB-first calculation.
pub(super) fn check_bytes(payload: &[u8]) -> [u8; ECC_BYTES] {
    let mut remainder = u32::MAX;
    for byte in [0xa1, 0xf8].into_iter().chain(payload.iter().copied()) {
        remainder ^= u32::from(byte) << 24;
        for _ in 0..8 {
            let feedback = remainder >> 31;
            remainder = (remainder << 1) ^ (POLYNOMIAL * feedback);
        }
    }
    remainder.to_be_bytes()
}

/// Correct a single burst of at most five bits in the payload or check bytes.
/// The register is the XOR of the recorded and calculated check bytes.
/// Count positions from the last bit of the check bytes toward the payload.
pub(super) fn correct_burst(payload: &mut [u8], mut syndrome: u32) -> bool {
    let check_bits = ECC_BYTES * 8;
    let field_bits = (payload.len() + ECC_BYTES) * 8;
    for offset in 0..field_bits {
        let low_bit = syndrome & 1;
        let width = u32::BITS - syndrome.leading_zeros();
        if low_bit != 0 && width <= MAX_BURST_BITS && offset + width as usize <= field_bits {
            for bit in 0..width {
                let position = offset + bit as usize;
                if syndrome & (1 << bit) != 0 && position >= check_bits {
                    let index = field_bits - 1 - position;
                    payload[index / 8] ^= 0x80 >> (index % 8);
                }
            }
            return true;
        }
        // Undo one multiplication by x in the generator's remainder space.
        syndrome = ((syndrome ^ (POLYNOMIAL * low_bit)) >> 1) | (low_bit << 31);
    }
    false
}
