//! Apple's Wi-Fi location wire format and a local fix from returned access points.

#[derive(Clone, Debug, PartialEq)]
pub struct Spot { pub mac: String, pub lat: f64, pub lon: f64, pub accuracy: i64 }

pub fn apple_mac(mac: &str) -> String {
    mac.split(':').map(|part| u8::from_str_radix(part, 16).map_or_else(|_| part.to_ascii_lowercase(), |n| format!("{n:x}")))
        .collect::<Vec<_>>().join(":")
}

fn varint(mut value: u64, out: &mut Vec<u8>) {
    while value >= 128 { out.push((value as u8) | 0x80); value >>= 7; }
    out.push(value as u8);
}

fn bytes_field(field: u64, bytes: &[u8], out: &mut Vec<u8>) {
    varint(field << 3 | 2, out);
    varint(bytes.len() as u64, out);
    out.extend_from_slice(bytes);
}

pub fn request(macs: &[String]) -> Vec<u8> {
    const HEADER: &[u8] = b"\x00\x01\x00\x05en_US\x00\x13com.apple.locationd\x00\x0a8.1.12B411\x00\x00\x00\x01\x00\x00";
    let mut payload = Vec::new();
    for mac in macs {
        let mut point = Vec::new();
        bytes_field(1, apple_mac(mac).as_bytes(), &mut point);
        let mut encoded = Vec::new();
        bytes_field(2, &point, &mut encoded);
        if payload.len() + encoded.len() + 4 > u16::MAX as usize { break; }
        payload.extend_from_slice(&encoded);
    }
    varint(3 << 3, &mut payload);
    varint(0, &mut payload);
    varint(4 << 3, &mut payload);
    varint(1, &mut payload);
    let mut out = HEADER.to_vec();
    out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    out.extend_from_slice(&payload);
    out
}

struct Decoder<'a> { data: &'a [u8], pos: usize }
impl<'a> Decoder<'a> {
    fn new(data: &'a [u8]) -> Self { Self { data, pos: 0 } }
    fn varint(&mut self) -> Result<u64, String> {
        let mut value = 0_u64;
        for shift in (0..70).step_by(7) {
            let byte = *self.data.get(self.pos).ok_or("Truncated Wi-Fi response")?;
            self.pos += 1;
            if shift == 63 && byte > 1 { return Err("Invalid Wi-Fi varint".into()); }
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 { return Ok(value); }
        }
        Err("Invalid Wi-Fi varint".into())
    }
    fn bytes(&mut self) -> Result<&'a [u8], String> {
        let len = usize::try_from(self.varint()?).map_err(|_| "Invalid Wi-Fi length")?;
        let end = self.pos.checked_add(len).filter(|&end| end <= self.data.len()).ok_or("Truncated Wi-Fi response")?;
        let bytes = &self.data[self.pos..end];
        self.pos = end;
        Ok(bytes)
    }
    fn skip(&mut self, wire: u64) -> Result<(), String> {
        match wire {
            0 => { self.varint()?; }
            1 | 5 => {
                let size = if wire == 1 { 8 } else { 4 };
                self.pos = self.pos.checked_add(size).filter(|&end| end <= self.data.len()).ok_or("Truncated Wi-Fi response")?;
            }
            2 => { self.bytes()?; }
            _ => return Err("Invalid Wi-Fi wire type".into()),
        }
        Ok(())
    }
    fn field(&mut self) -> Result<(u64, u64), String> {
        let key = self.varint()?;
        let field = key >> 3;
        let wire = key & 7;
        if field == 0 { return Err("Invalid Wi-Fi field".into()); }
        Ok((field, wire))
    }
}

type RawCoordinates = (Option<i64>, Option<i64>, Option<i64>);

fn coordinates(data: &[u8]) -> Result<RawCoordinates, String> {
    let mut d = Decoder::new(data);
    let (mut lat, mut lon, mut accuracy) = (None, None, None);
    while d.pos < data.len() {
        let (field, wire) = d.field()?;
        match (field, wire) {
            (1, 0) => lat = Some(d.varint()? as i64),
            (2, 0) => lon = Some(d.varint()? as i64),
            (3, 0) => accuracy = Some(d.varint()? as i64),
            _ => d.skip(wire)?,
        }
    }
    Ok((lat, lon, accuracy))
}

fn point(data: &[u8]) -> Result<Option<Spot>, String> {
    let mut d = Decoder::new(data);
    let (mut mac, mut location) = (None, None);
    while d.pos < data.len() {
        let (field, wire) = d.field()?;
        match (field, wire) {
            (1, 2) => mac = Some(std::str::from_utf8(d.bytes()?).map_err(|_| "Invalid Wi-Fi MAC")?.to_string()),
            (2, 2) => location = Some(coordinates(d.bytes()?)?),
            _ => d.skip(wire)?,
        }
    }
    let (Some(mac), Some((Some(lat), Some(lon), Some(accuracy)))) = (mac, location) else { return Ok(None); };
    let (lat, lon) = (lat as f64 / 1e8, lon as f64 / 1e8);
    if lat <= -180.0 || accuracy < 0 || !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon) {
        return Ok(None);
    }
    Ok(Some(Spot { mac: apple_mac(&mac), lat, lon, accuracy }))
}

pub fn parse(answer: &[u8]) -> Result<Vec<Spot>, String> {
    let data = answer.get(10..).ok_or("Truncated Wi-Fi response")?;
    let mut d = Decoder::new(data);
    let mut spots = Vec::new();
    while d.pos < data.len() {
        let (field, wire) = d.field()?;
        if (field, wire) == (2, 2) {
            if let Some(spot) = point(d.bytes()?)? { spots.push(spot); }
        } else { d.skip(wire)?; }
    }
    Ok(spots)
}

pub fn fix(asked: &[(String, i64)], spots: &[Spot]) -> Option<(f64, f64)> {
    let mut matched: Vec<_> = spots.iter().filter_map(|spot| {
        asked.iter().find(|(mac, _)| apple_mac(mac) == spot.mac).map(|(_, signal)| (spot, (*signal + 100).max(1) as f64))
    }).collect();
    if matched.len() >= 2 {
        let mut lats: Vec<_> = matched.iter().map(|(spot, _)| spot.lat).collect();
        let mut lons: Vec<_> = matched.iter().map(|(spot, _)| spot.lon).collect();
        lats.sort_by(f64::total_cmp);
        lons.sort_by(f64::total_cmp);
        let median = |values: &[f64]| (values[(values.len() - 1) / 2] + values[values.len() / 2]) / 2.0;
        let (lat, lon) = (median(&lats), median(&lons));
        matched.retain(|(spot, _)| {
            let dy = (spot.lat - lat).to_radians();
            let dx = (spot.lon - lon).to_radians();
            let a = (dy / 2.0).sin().powi(2) + lat.to_radians().cos() * spot.lat.to_radians().cos() * (dx / 2.0).sin().powi(2);
            2.0 * 6371.0 * a.sqrt().asin() <= 2.0
        });
    }
    let total: f64 = matched.iter().map(|(_, weight)| weight).sum();
    (total > 0.0).then(|| (matched.iter().map(|(spot, weight)| spot.lat * weight).sum::<f64>() / total,
        matched.iter().map(|(spot, weight)| spot.lon * weight).sum::<f64>() / total))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn response(points: &[(&str, i64, i64, i64)]) -> Vec<u8> {
        let mut out = vec![0; 10];
        for (mac, lat, lon, accuracy) in points {
            let mut coords = Vec::new();
            for (field, value) in [(1, *lat), (2, *lon), (3, *accuracy)] {
                varint(field << 3, &mut coords); varint(value as u64, &mut coords);
            }
            let mut point = Vec::new();
            bytes_field(1, mac.as_bytes(), &mut point);
            bytes_field(2, &coords, &mut point);
            bytes_field(2, &point, &mut out);
        }
        out
    }
    #[test]
    fn request_and_parse() {
        assert_eq!(apple_mac("00:54:AF:0B:6E:0D"), "0:54:af:b:6e:d");
        let request = request(&["00:54:AF:0B:6E:0D".into()]);
        assert!(request.windows(b"0:54:af:b:6e:d".len()).any(|s| s == b"0:54:af:b:6e:d"));
        let answer = response(&[("10:20:30:40:50:60", 4_750_000_000, -1_225_000_000, 30),
            ("11:20:30:40:50:60", -18_000_000_000, 0, -1)]);
        let spots = parse(&answer).expect("parse");
        assert_eq!(spots, [Spot { mac: "10:20:30:40:50:60".into(), lat: 47.5, lon: -12.25, accuracy: 30 }]);
        assert!(parse(&answer[..answer.len() - 1]).is_err());
        assert!(parse(&answer[..9]).is_err());
    }
    #[test]
    fn ignores_neighbours_and_outliers() {
        let spots = parse(&response(&[("10:20:30:40:50:60", 4_750_000_000, 1_000_000_000, 20),
            ("12:20:30:40:50:60", 4_750_010_000, 1_000_010_000, 20),
            ("14:20:30:40:50:60", 4_800_000_000, 1_000_000_000, 20),
            ("16:20:30:40:50:60", 4_750_000_000, 1_000_000_000, 20)])).expect("parse");
        let asked = [("10:20:30:40:50:60".into(), -50), ("12:20:30:40:50:60".into(), -60),
            ("14:20:30:40:50:60".into(), -70)];
        let (lat, lon) = fix(&asked, &spots).expect("fix");
        assert!((47.5..47.501).contains(&lat) && (10.0..10.001).contains(&lon));
        assert!(fix(&[], &spots).is_none());
    }
}
