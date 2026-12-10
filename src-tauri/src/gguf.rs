use crate::config::Config;
use crate::models::{inspect_bundle, ModelInfo, Shard};
use serde::Serialize;
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufRead, BufReader, Read};
use std::path::Path;

#[derive(Serialize)]
pub struct ModelDetails {
    #[serde(flatten)]
    model: ModelInfo,
    file_name: String,
    shards: Vec<Shard>,
    gguf_version: u32,
    architecture: Option<String>,
    model_name: Option<String>,
    quantization: Option<String>,
    context_length: Option<u64>,
    embedding_length: Option<u64>,
    block_count: Option<u64>,
    vocab_size: Option<u64>,
    configured_context_length: u32,
    pub(crate) estimated_kv_gb: Option<f64>,
    pub estimated_memory_gb: f64,
    elapsed_ms: f64,
}

struct Reader {
    file: BufReader<File>,
    position: u64,
    length: u64,
    big_endian: bool,
}

impl Reader {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let length = file.metadata()?.len();
        Ok(Self {
            file: BufReader::with_capacity(64 * 1024, file),
            position: 0,
            length,
            big_endian: false,
        })
    }

    fn bytes<const N: usize>(&mut self) -> io::Result<[u8; N]> {
        let mut bytes = [0; N];
        self.file.read_exact(&mut bytes)?;
        self.position += N as u64;
        Ok(bytes)
    }

    fn u16(&mut self) -> io::Result<u16> {
        let value = self.bytes()?;
        Ok(if self.big_endian {
            u16::from_be_bytes(value)
        } else {
            u16::from_le_bytes(value)
        })
    }

    fn u32(&mut self) -> io::Result<u32> {
        let value = self.bytes()?;
        Ok(if self.big_endian {
            u32::from_be_bytes(value)
        } else {
            u32::from_le_bytes(value)
        })
    }

    fn u64(&mut self) -> io::Result<u64> {
        let value = self.bytes()?;
        Ok(if self.big_endian {
            u64::from_be_bytes(value)
        } else {
            u64::from_le_bytes(value)
        })
    }

    fn skip(&mut self, amount: u64) -> io::Result<()> {
        let offset = i64::try_from(amount).map_err(|_| invalid("GGUF 字段长度过大"))?;
        let end = self.position.saturating_add(amount);
        if end > self.length {
            return Err(invalid("GGUF 元数据超出文件边界"));
        }
        self.file.seek_relative(offset)?;
        self.position = end;
        Ok(())
    }

    fn string(&mut self, max: u64) -> io::Result<String> {
        let length = self.u64()?;
        if length > max || length > self.length.saturating_sub(self.position) {
            return Err(invalid("GGUF 字符串长度无效"));
        }
        let mut bytes = vec![0; length as usize];
        self.file.read_exact(&mut bytes)?;
        self.position += length;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }

    fn integer(&mut self, kind: u32) -> io::Result<Option<u64>> {
        let number = match kind {
            0 => Some(self.bytes::<1>()?[0] as u64),
            1 => u64::try_from(self.bytes::<1>()?[0] as i8).ok(),
            2 => Some(self.u16()?.into()),
            3 => u64::try_from(self.u16()? as i16).ok(),
            4 => Some(self.u32()?.into()),
            5 => u64::try_from(self.u32()? as i32).ok(),
            10 => Some(self.u64()?),
            11 => u64::try_from(self.u64()? as i64).ok(),
            _ => {
                self.skip_values(kind, 1, 0)?;
                None
            }
        };
        Ok(number)
    }

    fn skip_strings(&mut self, mut count: u64) -> io::Result<()> {
        if count > self.length.saturating_sub(self.position) / 8 {
            return Err(invalid("GGUF 字符串数组长度无效"));
        }

        while count > 0 {
            let bytes = self.file.fill_buf()?;
            let mut offset = 0;
            // Skip strings in a batch while they fit in the current read buffer.
            while count > 0 && bytes.len() - offset >= 8 {
                let length = bytes[offset..offset + 8].try_into().expect("eight bytes");
                let length = if self.big_endian {
                    u64::from_be_bytes(length)
                } else {
                    u64::from_le_bytes(length)
                };
                if length > (bytes.len() - offset - 8) as u64 {
                    break;
                }
                offset += 8 + length as usize;
                count -= 1;
            }
            self.file.consume(offset);
            self.position += offset as u64;
            if count > 0 {
                let length = self.u64()?;
                self.skip(length)?;
                count -= 1;
            }
        }
        Ok(())
    }

    fn skip_values(&mut self, kind: u32, count: u64, depth: u8) -> io::Result<()> {
        let width = match kind {
            0 | 1 | 7 => 1,
            2 | 3 => 2,
            4..=6 => 4,
            10..=12 => 8,
            8 => return self.skip_strings(count),
            9 if depth < 4 => {
                if count > self.length.saturating_sub(self.position) / 12 {
                    return Err(invalid("GGUF 数组长度无效"));
                }
                for _ in 0..count {
                    let kind = self.u32()?;
                    let count = self.u64()?;
                    self.skip_values(kind, count, depth + 1)?;
                }
                return Ok(());
            }
            _ => return Err(invalid("GGUF 元数据类型不受支持")),
        };
        self.skip(
            count
                .checked_mul(width)
                .ok_or_else(|| invalid("GGUF 数组长度溢出"))?,
        )
    }
}

fn invalid(message: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

struct Metadata {
    version: u32,
    architecture: Option<String>,
    name: Option<String>,
    vocab: Option<u64>,
    numbers: HashMap<String, u64>,
}

impl Metadata {
    fn read(path: &Path) -> io::Result<Self> {
        let mut reader = Reader::open(path)?;
        if &reader.bytes::<4>()? != b"GGUF" {
            return Err(invalid("文件缺少 GGUF 标识"));
        }
        let bytes: [u8; 4] = reader.bytes()?;
        let mut version = u32::from_le_bytes(bytes);
        if version != 2 && version != 3 {
            reader.big_endian = true;
            version = u32::from_be_bytes(bytes);
        }
        if !matches!(version, 2 | 3) {
            return Err(invalid("仅支持 GGUF v2、v3 元数据"));
        }
        let _tensor_count = reader.u64()?;
        let count = reader.u64()?;
        if count > 100_000 || count > reader.length / 12 {
            return Err(invalid("GGUF 元数据条目数无效"));
        }
        let mut meta = Self {
            version,
            architecture: None,
            name: None,
            vocab: None,
            numbers: HashMap::new(),
        };
        for _ in 0..count {
            let key = reader.string(16 * 1024)?;
            let kind = reader.u32()?;
            if kind == 8 && matches!(key.as_str(), "general.architecture" | "general.name") {
                let value = reader.string(1024 * 1024)?;
                if key == "general.architecture" {
                    meta.architecture = Some(value);
                } else {
                    meta.name = Some(value);
                }
            } else if kind == 9 && key == "tokenizer.ggml.tokens" {
                let element = reader.u32()?;
                let length = reader.u64()?;
                meta.vocab = Some(length);
                reader.skip_values(element, length, 0)?;
            } else if key == "general.file_type"
                || [
                    ".context_length",
                    ".embedding_length",
                    ".block_count",
                    ".attention.head_count",
                    ".full_attention_interval",
                    ".attention.head_count_kv",
                    ".attention.key_length",
                    ".attention.value_length",
                ]
                .iter()
                .any(|suffix| key.ends_with(suffix))
            {
                if let Some(number) = reader.integer(kind)? {
                    meta.numbers.insert(key, number);
                }
            } else {
                reader.skip_values(kind, 1, 0)?;
            }
        }
        Ok(meta)
    }

    fn number(&self, name: &str) -> Option<u64> {
        let arch = self.architecture.as_ref()?;
        self.numbers.get(&format!("{arch}.{name}")).copied()
    }

    fn quantization(&self, name: &str) -> Option<String> {
        let upper = name.to_ascii_uppercase();
        let modes = [
            "Q6_K_XL", "Q5_K_XL", "Q4_K_XL", "Q3_K_XL", "Q2_K_XL", "IQ4_XS", "IQ4_NL", "IQ3_XXS",
            "IQ3_S", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ1_M", "IQ1_S", "Q5_K_M", "Q5_K_S", "Q4_K_M",
            "Q4_K_S", "Q3_K_L", "Q3_K_M", "Q3_K_S", "Q6_K", "Q5_K", "Q4_K", "Q3_K", "Q2_K", "Q8_0",
            "Q5_1", "Q5_0", "Q4_1", "Q4_0", "BF16", "F16", "F32",
        ];
        for mode in modes {
            if upper.match_indices(mode).any(|(pos, _)| {
                (pos == 0 || !upper.as_bytes()[pos - 1].is_ascii_alphanumeric())
                    && upper
                        .as_bytes()
                        .get(pos + mode.len())
                        .is_none_or(|c| !c.is_ascii_alphanumeric())
            }) {
                return Some(mode.to_owned());
            }
        }
        let kind = *self.numbers.get("general.file_type")?;
        let label = match kind {
            0 => "F32",
            1 => "F16",
            2 => "Q4_0",
            3 => "Q4_1",
            7 => "Q8_0",
            8 => "Q5_0",
            9 => "Q5_1",
            10 => "Q2_K",
            11 => "Q3_K_S",
            12 => "Q3_K_M",
            13 => "Q3_K_L",
            14 => "Q4_K_S",
            15 => "Q4_K_M",
            16 => "Q5_K_S",
            17 => "Q5_K_M",
            18 => "Q6_K",
            19 => "IQ2_XXS",
            20 => "IQ2_XS",
            21 => "Q2_K_S",
            22 => "IQ3_XS",
            23 => "IQ3_XXS",
            24 => "IQ1_S",
            25 => "IQ4_NL",
            26 => "IQ3_S",
            27 => "IQ3_M",
            28 => "IQ2_S",
            29 => "IQ2_M",
            30 => "IQ4_XS",
            31 => "IQ1_M",
            32 => "BF16",
            _ => return None,
        };
        Some(label.into())
    }
}

fn kv_width(cache: &str) -> f64 {
    match cache {
        // Each f16 element occupies two bytes before quantization.
        "f16" => 2.0,
        "q8_0" => 2.0 * 0.53,
        "q4_0" => 2.0 * 0.28,
        "iq4_nl" => 18.0 / 32.0,
        "q4_1" => 20.0 / 32.0,
        "q5_0" => 22.0 / 32.0,
        "q5_1" => 24.0 / 32.0,
        "f32" => 4.0,
        _ => 2.0,
    }
}

pub fn inspect(config: &Config, path: &str) -> Result<ModelDetails, String> {
    let start = std::time::Instant::now();
    let (model, shards) = inspect_bundle(config, path)?;
    let meta = Metadata::read(&model.absolute_path)
        .map_err(|err| format!("无法解析 GGUF 文件头：{err}"))?;
    let preset = config.preset(&model.relative_path);
    let blocks = meta.number("block_count");
    let embedding = meta.number("embedding_length");
    let key_value_heads = meta
        .number("attention.head_count_kv")
        .or_else(|| meta.number("attention.head_count"));
    let default_width = embedding
        .zip(meta.number("attention.head_count"))
        .and_then(|(embed, heads)| embed.checked_div(heads));
    let key_width = meta.number("attention.key_length").or(default_width);
    let value_width = meta.number("attention.value_length").or(default_width);
    // Hybrid recurrent architectures store attention KV only on their full-attention layers.
    let attention_layers = blocks.map(|layers| {
        meta.number("full_attention_interval")
            .filter(|interval| *interval > 1)
            .map_or(layers, |interval| layers.div_ceil(interval))
    });
    let estimated_kv_gb = attention_layers
        .zip(key_value_heads)
        .zip(key_width.zip(value_width))
        .map(|((layers, heads), (keys, values))| {
            f64::from(preset.context())
                * layers as f64
                * heads as f64
                * (keys as f64 * kv_width(preset.cache_k())
                    + values as f64 * kv_width(preset.cache_v()))
                / 1e9
        })
        .or_else(|| {
            attention_layers.zip(embedding).map(|(layers, width)| {
                f64::from(preset.context())
                    * layers as f64
                    * width as f64
                    * (kv_width(preset.cache_k()) + kv_width(preset.cache_v()))
                    / 1e9
            })
        });
    let file_name = model
        .absolute_path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    Ok(ModelDetails {
        estimated_memory_gb: model.size_gb
            + estimated_kv_gb.unwrap_or(0.0)
            + preset
                .projector()
                .and_then(|path| path.metadata().ok())
                .map_or(0.0, |file| file.len() as f64 / 1e9),
        model,
        quantization: meta.quantization(&file_name),
        file_name,
        shards,
        gguf_version: meta.version,
        context_length: meta.number("context_length"),
        embedding_length: embedding,
        block_count: blocks,
        architecture: meta.architecture,
        model_name: meta.name,
        vocab_size: meta.vocab,
        configured_context_length: preset.context(),
        estimated_kv_gb,
        elapsed_ms: start.elapsed().as_secs_f64() * 1000.0,
    })
}
