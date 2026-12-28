/// Appends an identity sequence to an identity transcript: its length, then each identity in
/// the given order.
///
/// Callers pass identities in canonical order so equal sets frame equally.
///
/// # Errors
///
/// Returns `ArithmeticOverflow` when the sequence length has no `u64` representation.
pub fn write_ids(
    mut writer: crate::identity::FrameWriter,
    ids: &[crate::identity::Id],
) -> crate::error::CampaignResult<crate::identity::FrameWriter> {
    writer = writer.seq_len(crate::identity::usize_to_u64(ids.len())?);
    for id in ids {
        writer = writer.id(*id);
    }
    Ok(writer)
}
