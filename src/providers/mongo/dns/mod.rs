// SRV resolution for `mongodb+srv` on platforms without a resolver
// configuration.
//
// The MongoDB driver resolves SRV/TXT through trust-dns, which reads
// `/etc/resolv.conf`; Android has no such file, so the driver cannot expand
// an SRV hub address there. This module expands the address itself against
// the platform's DNS servers and hands the driver an ordinary
// `mongodb://` URI, leaving every platform with a readable configuration on
// the driver's own path.
//
// Layout:
// - `platform` decides where resolver configuration comes from and finds
//   the platform's DNS servers;
// - `message` is the minimal DNS wire format (query encoding, answer
//   parsing with compression);
// - `lookup` performs the UDP exchange and the SRV/TXT semantics;
// - `expand` rewrites the connection string around the discovered seeds.
//
// The connection string carries credentials: it is never logged, and
// errors name the rule, not the address.

mod expand;
mod lookup;
mod message;
mod platform;

pub(crate) use lookup::parse_client_options;

#[cfg(test)]
mod tests;
