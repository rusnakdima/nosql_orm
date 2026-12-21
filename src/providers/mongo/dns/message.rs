// Minimal DNS wire format: enough to ask one question and read the answer
// records `mongodb+srv` discovery needs (SRV and TXT).
//
// The driver's resolver cannot be pointed at platform nameservers, so this
// module speaks DNS itself. It never sees the connection string: the caller
// passes only a hostname, and errors name the malformed field, not the
// queried name.

use crate::error::{OrmError, OrmResult};

const RESPONSE: u16 = 0x8000;
const TRUNCATED: u16 = 0x0200;
const RECURSION_DESIRED: u16 = 0x0100;
const RCODE_MASK: u16 = 0x000f;

// Compression pointers may chain; a real message nests only a few.
const MAX_POINTER_JUMPS: usize = 64;
// A DNS name is at most 255 bytes on the wire, labels at most 63.
const MAX_NAME_LEN: usize = 255;
const MAX_LABEL_LEN: usize = 63;

// Record types this module understands.
const TYPE_TXT: u16 = 16;
const TYPE_SRV: u16 = 33;

// One question/record type to query.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecordType {
  Srv,
  Txt,
}

impl RecordType {
  fn code(self) -> u16 {
    match self {
      RecordType::Srv => TYPE_SRV,
      RecordType::Txt => TYPE_TXT,
    }
  }
}

// The RDATA of one answer record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RecordData {
  Srv {
    priority: u16,
    weight: u16,
    port: u16,
    target: String,
  },
  Txt(Vec<String>),
  Other,
}

// One answer record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Record {
  pub name: String,
  pub ttl: u32,
  pub data: RecordData,
}

// A parsed DNS response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Message {
  pub id: u16,
  pub is_response: bool,
  pub truncated: bool,
  pub rcode: u8,
  pub answers: Vec<Record>,
}

// Encode a recursive query for one name and record type.
pub(crate) fn encode_query(id: u16, name: &str, record_type: RecordType) -> OrmResult<Vec<u8>> {
  let mut packet = Vec::with_capacity(32 + name.len());
  packet.extend_from_slice(&id.to_be_bytes());
  packet.extend_from_slice(&RECURSION_DESIRED.to_be_bytes());
  packet.extend_from_slice(&1u16.to_be_bytes()); // one question
  packet.extend_from_slice(&[0; 6]); // no answers, authorities or additionals

  let name = name.trim_end_matches('.');
  if name.is_empty() || name.len() + 2 > MAX_NAME_LEN {
    return Err(malformed("DNS name is empty or too long"));
  }
  for label in name.split('.') {
    if label.is_empty() || label.len() > MAX_LABEL_LEN {
      return Err(malformed("DNS name has an empty or oversized label"));
    }
    packet.push(label.len() as u8);
    packet.extend_from_slice(label.as_bytes());
  }
  packet.push(0);
  packet.extend_from_slice(&record_type.code().to_be_bytes());
  packet.extend_from_slice(&1u16.to_be_bytes()); // class IN
  Ok(packet)
}

// Parse a response, keeping only the header fields and the answer records.
pub(crate) fn parse_message(bytes: &[u8]) -> OrmResult<Message> {
  let mut reader = Reader::new(bytes);
  let id = reader.u16()?;
  let flags = reader.u16()?;
  let questions = reader.u16()?;
  let answer_count = reader.u16()?;
  reader.skip(4)?; // authority and additional counts
  for _ in 0..questions {
    reader.name()?;
    reader.skip(4)?; // type + class
  }
  let mut answers = Vec::with_capacity(answer_count as usize);
  for _ in 0..answer_count {
    answers.push(reader.record()?);
  }
  Ok(Message {
    id,
    is_response: flags & RESPONSE != 0,
    truncated: flags & TRUNCATED != 0,
    rcode: (flags & RCODE_MASK) as u8,
    answers,
  })
}

// A cursor over one DNS message.
struct Reader<'a> {
  bytes: &'a [u8],
  pos: usize,
}

impl<'a> Reader<'a> {
  fn new(bytes: &'a [u8]) -> Self {
    Self { bytes, pos: 0 }
  }

  fn u8(&mut self) -> OrmResult<u8> {
    let value = *self
      .bytes
      .get(self.pos)
      .ok_or_else(|| malformed("DNS message ends early"))?;
    self.pos += 1;
    Ok(value)
  }

  fn u16(&mut self) -> OrmResult<u16> {
    let bytes = self.take(2)?;
    Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
  }

  fn u32(&mut self) -> OrmResult<u32> {
    let bytes = self.take(4)?;
    Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
  }

  fn take(&mut self, len: usize) -> OrmResult<&'a [u8]> {
    let end = self
      .pos
      .checked_add(len)
      .ok_or_else(|| malformed("DNS message length overflows"))?;
    let slice = self
      .bytes
      .get(self.pos..end)
      .ok_or_else(|| malformed("DNS message ends early"))?;
    self.pos = end;
    Ok(slice)
  }

  fn skip(&mut self, len: usize) -> OrmResult<()> {
    self.take(len).map(|_| ())
  }

  // A domain name, following compression pointers (RFC 1035 4.1.4). The
  // pointer target may be anywhere earlier in the message; only the bytes
  // of the first (non-jumped) segment count against the caller's position.
  fn name(&mut self) -> OrmResult<String> {
    let mut labels: Vec<String> = Vec::new();
    let mut pos = self.pos;
    let mut jumped = false;
    let mut jumps = 0;
    loop {
      let length = *self
        .bytes
        .get(pos)
        .ok_or_else(|| malformed("DNS name ends early"))?;
      match length & 0xc0 {
        0xc0 => {
          let second = *self
            .bytes
            .get(pos + 1)
            .ok_or_else(|| malformed("DNS name pointer ends early"))?;
          if jumps >= MAX_POINTER_JUMPS {
            return Err(malformed("DNS name pointer loop"));
          }
          jumps += 1;
          if !jumped {
            self.pos = pos + 2;
            jumped = true;
          }
          pos = (((length & 0x3f) as usize) << 8) | second as usize;
        }
        0x00 => {
          let start = pos + 1;
          let end = start + length as usize;
          if length == 0 {
            if !jumped {
              self.pos = start;
            }
            break;
          }
          let label = self
            .bytes
            .get(start..end)
            .ok_or_else(|| malformed("DNS label ends early"))?;
          labels.push(String::from_utf8_lossy(label).into_owned());
          pos = end;
        }
        _ => return Err(malformed("DNS name uses an unsupported label type")),
      }
    }
    Ok(labels.join("."))
  }

  fn record(&mut self) -> OrmResult<Record> {
    let name = self.name()?;
    let record_type = self.u16()?;
    let _class = self.u16()?;
    let ttl = self.u32()?;
    let length = self.u16()? as usize;
    let data_start = self.pos;
    let data = match record_type {
      TYPE_SRV => {
        let priority = self.u16()?;
        let weight = self.u16()?;
        let port = self.u16()?;
        let target = self.name()?;
        RecordData::Srv {
          priority,
          weight,
          port,
          target,
        }
      }
      TYPE_TXT => {
        let mut parts = Vec::new();
        while self.pos < data_start + length {
          let part_len = self.u8()? as usize;
          parts.push(String::from_utf8_lossy(self.take(part_len)?).into_owned());
        }
        RecordData::Txt(parts)
      }
      _ => {
        self.skip(length)?;
        RecordData::Other
      }
    };
    // The declared RDATA length is authoritative: record-local parsing must
    // not run past it into the next record (or stop short of it).
    if self.pos != data_start + length {
      return Err(malformed(
        "DNS record data does not match its declared length",
      ));
    }
    Ok(Record { name, ttl, data })
  }
}

fn malformed(reason: &str) -> OrmError {
  OrmError::Connection(format!("DNS resolution failed: {reason}"))
}
