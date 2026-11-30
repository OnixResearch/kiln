//! Canonical case identity and output encoding.

pub(super) fn case_identity(
    draft: &super::CorpusCaseDraft,
) -> Result<crate::digest::Identity, super::CorpusError> {
    let workload_bytes = workload_bytes(draft.workload);
    let left_bytes = value_bytes(&draft.left)?;
    let right_bytes = value_bytes(&draft.right)?;
    crate::digest::Identity::derive(
        super::CASE_IDENTITY_DOMAIN,
        &[&workload_bytes, &left_bytes, &right_bytes],
    )
    .map_err(super::CorpusError::Identity)
}

fn workload_bytes(workload: super::CorpusWorkload) -> alloc::vec::Vec<u8> {
    let mut bytes = alloc::vec::Vec::new();
    match workload {
        super::CorpusWorkload::Stencil2d { rows, columns, .. } => {
            bytes.extend_from_slice(&[
                super::STENCIL_TAG,
                super::ZERO_BOUNDARY_TAG,
                super::WRAPPING_U32_TAG,
            ]);
            bytes.extend_from_slice(&rows.to_le_bytes());
            bytes.extend_from_slice(&columns.to_le_bytes());
        }
        super::CorpusWorkload::TiledMatrixMultiply {
            rows,
            shared,
            columns,
            tile_size,
            ..
        } => {
            bytes.extend_from_slice(&[super::MATRIX_TAG, super::WRAPPING_U32_TAG]);
            bytes.extend_from_slice(&rows.to_le_bytes());
            bytes.extend_from_slice(&shared.to_le_bytes());
            bytes.extend_from_slice(&columns.to_le_bytes());
            bytes.extend_from_slice(&tile_size.to_le_bytes());
        }
        super::CorpusWorkload::Reduction { element_count, .. } => {
            bytes.extend_from_slice(&[super::REDUCTION_TAG, super::WRAPPING_U32_TAG]);
            bytes.extend_from_slice(&element_count.to_le_bytes());
        }
    }
    debug_assert!(!bytes.is_empty());
    debug_assert!(bytes.len() > 1);
    bytes
}

fn value_bytes(values: &[u32]) -> Result<alloc::vec::Vec<u8>, super::CorpusError> {
    let capacity_bytes = values
        .len()
        .checked_mul(super::U32_BYTE_COUNT)
        .ok_or(super::CorpusError::ShapeOverflow)?;
    let mut bytes = alloc::vec::Vec::with_capacity(capacity_bytes);
    for value in values {
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    debug_assert_eq!(bytes.len(), capacity_bytes);
    Ok(bytes)
}

pub(super) fn canonical_output_bytes(
    workload: super::CorpusWorkload,
    output: &super::CorpusOutputDraft,
) -> Result<alloc::vec::Vec<u8>, super::CorpusError> {
    let values = value_bytes(&output.values)?;
    let value_count =
        u32::try_from(output.values.len()).map_err(|_| super::CorpusError::OutputLength)?;
    let workload_tag = match workload {
        super::CorpusWorkload::Stencil2d { .. } => super::STENCIL_TAG,
        super::CorpusWorkload::TiledMatrixMultiply { .. } => super::MATRIX_TAG,
        super::CorpusWorkload::Reduction { .. } => super::REDUCTION_TAG,
    };
    let u32_fields_bytes = super::U32_BYTE_COUNT
        .checked_mul(super::OUTPUT_U32_FIELD_COUNT)
        .ok_or(super::CorpusError::ShapeOverflow)?;
    let fixed_bytes = super::OUTPUT_SCHEMA_BYTES
        .len()
        .checked_add(output.case.as_bytes().len())
        .and_then(|count| count.checked_add(1))
        .and_then(|count| count.checked_add(u32_fields_bytes))
        .ok_or(super::CorpusError::ShapeOverflow)?;
    let capacity_bytes = fixed_bytes
        .checked_add(values.len())
        .ok_or(super::CorpusError::ShapeOverflow)?;
    let mut bytes = alloc::vec::Vec::with_capacity(capacity_bytes);
    bytes.extend_from_slice(super::OUTPUT_SCHEMA_BYTES);
    bytes.extend_from_slice(output.case.as_bytes());
    bytes.push(workload_tag);
    bytes.extend_from_slice(&output.rows.to_le_bytes());
    bytes.extend_from_slice(&output.columns.to_le_bytes());
    bytes.extend_from_slice(&value_count.to_le_bytes());
    bytes.extend_from_slice(&values);
    debug_assert_eq!(bytes.len(), capacity_bytes);
    Ok(bytes)
}
