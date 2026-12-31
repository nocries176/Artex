mod common;

use artex_bytecode::{
    Constant, Module, Prototype, RootPrototype, UpvalueDescriptor, UpvalueSource, DIALECT_LUA51,
    FORMAT_MAJOR, FORMAT_MINOR, HEADER_LEN, MAGIC,
};
use common::{inst, inst_bx, return_none};

struct Rng {
    state: u64,
}

impl Rng {
    fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    fn next_u64(&mut self) -> u64 {
        // xorshift64*: small, deterministic and dependency-free.
        let mut x = self.state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.state = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    fn below(&mut self, upper: usize) -> usize {
        assert!(upper > 0);
        (self.next_u64() % upper as u64) as usize
    }

    fn byte(&mut self) -> u8 {
        self.next_u64() as u8
    }
}

fn seed_module() -> Module {
    Module::new(
        vec![
            Constant::Nil,
            Constant::Boolean(true),
            Constant::Number(-12.5),
            Constant::Number(f64::from_bits(0x7ff8_0000_0000_0042)),
            Constant::String(b"global\0\xff".to_vec()),
        ],
        vec![Prototype {
            param_count: 1,
            is_vararg: true,
            max_registers: 4,
            upvalues: vec![UpvalueDescriptor {
                source: UpvalueSource::ParentRegister,
                index: 1,
            }],
            code: vec![
                inst_bx(artex_bytecode::Opcode::LoadK, 0, 2),
                inst(artex_bytecode::Opcode::GetUpval, 1, 0, 0),
                inst(artex_bytecode::Opcode::Add, 2, 0, 1),
                return_none(),
            ],
        }],
        vec![RootPrototype {
            proto_index: 0,
            capture_count: 1,
        }],
    )
}

fn mutate_valid_blob(rng: &mut Rng, blob: &[u8]) -> Vec<u8> {
    let mut bytes = blob.to_vec();
    match rng.below(6) {
        0 => {
            for _ in 0..1 + rng.below(8) {
                let index = rng.below(bytes.len());
                let bit = rng.below(8);
                bytes[index] ^= 1 << bit;
            }
        }
        1 => {
            let cut = rng.below(bytes.len() + 1);
            bytes.truncate(cut);
        }
        2 => {
            for _ in 0..1 + rng.below(16) {
                bytes.push(rng.byte());
            }
        }
        3 => {
            for _ in 0..1 + rng.below(6) {
                let index = rng.below(bytes.len());
                bytes[index] = rng.byte();
            }
        }
        4 => {
            let offset = rng.below(bytes.len().min(HEADER_LEN));
            bytes[offset] = rng.byte();
        }
        _ => {
            // Corrupt a small window with a repeated byte, provoking length
            // and count fields that are large but not necessarily zero.
            let start = rng.below(bytes.len());
            let end = (start + 1 + rng.below(8)).min(bytes.len());
            let value = match rng.below(4) {
                0 => 0xFF,
                1 => 0x00,
                2 => 0x80,
                _ => rng.byte(),
            };
            bytes[start..end].fill(value);
        }
    }
    bytes
}

fn header_with_random_payload(rng: &mut Rng) -> Vec<u8> {
    let payload_len = rng.below(128);
    let section_count = rng.below(12) as u16;
    let mut blob = Vec::with_capacity(HEADER_LEN + payload_len);
    blob.extend_from_slice(&MAGIC);
    blob.push(FORMAT_MAJOR);
    blob.push(FORMAT_MINOR);
    blob.push(DIALECT_LUA51);
    blob.push(0);
    blob.extend_from_slice(&section_count.to_le_bytes());
    blob.extend_from_slice(&(payload_len as u32).to_le_bytes());
    blob.extend_from_slice(&0u16.to_le_bytes());
    for _ in 0..payload_len {
        blob.push(rng.byte());
    }
    blob
}

#[test]
fn seeded_mutation_fuzz_never_panics_and_returns_structured_results() {
    let module = seed_module();
    module.validate().unwrap();
    let valid_blob = module.encode().unwrap();

    let mut rng = Rng::new(0xA47E_0B5C_4D21_9444);
    let mut accepted = 0usize;
    let mut rejected = 0usize;
    let mut corpus = [(0usize, 0usize); 3];

    for (corpus_index, stats) in corpus.iter_mut().enumerate() {
        let iterations = match corpus_index {
            0 => 20_000,
            1 => 10_000,
            _ => 2_000,
        };
        for _ in 0..iterations {
            let blob = match corpus_index {
                0 => mutate_valid_blob(&mut rng, &valid_blob),
                1 => header_with_random_payload(&mut rng),
                _ => {
                    let len = rng.below(96);
                    let mut blob = Vec::with_capacity(len);
                    for _ in 0..len {
                        blob.push(rng.byte());
                    }
                    blob
                }
            };
            match Module::decode(&blob) {
                Ok(decoded) => {
                    // Anything the decoder accepts must re-encode
                    // deterministically and remain valid (no partial/invalid
                    // module can escape).
                    decoded.validate().unwrap();
                    let encoded = decoded.encode().unwrap();
                    assert_eq!(Module::decode(&encoded).unwrap(), decoded);
                    accepted += 1;
                    stats.0 += 1;
                }
                Err(_) => {
                    rejected += 1;
                    stats.1 += 1;
                }
            }
        }
    }

    assert!(rejected > 0, "fuzz corpus must exercise rejection paths");
    assert!(
        accepted > 0,
        "some mutations should remain valid containers"
    );
    eprintln!(
        "fuzz seed=0x{:016X} total={} accepted={} rejected={} accepted/rejected per corpus={corpus:?}",
        0xA47E_0B5C_4D21_9444u64,
        accepted + rejected,
        accepted,
        rejected
    );
}
