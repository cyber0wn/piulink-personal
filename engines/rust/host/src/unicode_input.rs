pub fn events(bytes: &[u8]) -> impl Iterator<Item = (u16, bool)> + '_ {
    let text = std::str::from_utf8(bytes).unwrap_or_default();
    // Windows receives the UTF-16 sequence on the down edges, including
    // adjacent surrogate pairs. Release the same units in the same order.
    text.encode_utf16()
        .map(|unit| (unit, false))
        .chain(text.encode_utf16().map(|unit| (unit, true)))
}
