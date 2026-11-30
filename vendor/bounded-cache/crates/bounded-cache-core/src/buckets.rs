//! Pure hash-bucket chain algebra for lookups and eviction.
//!
//! Bucket heads live in a caller-supplied slice of `Option<u32>`. Chain
//! successors live in a parallel caller-supplied slice. All mutations are
//! bounds-guarded and allocate nothing.
//!
//! Precondition: the caller only passes a bucket index that was computed from
//! the stored hash of each node it manipulates.

/// A report that a bucket operation received an out-of-range value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BucketError {
    /// The bucket index is outside the bucket array.
    BucketIndexOutOfRange {
        /// The offending bucket index.
        bucket: usize,
        /// The length of the bucket array.
        length: usize,
    },
    /// A node index is outside the successor array.
    NodeIndexOutOfRange {
        /// The offending node index.
        index: u32,
        /// The length of the successor array.
        length: usize,
    },
}

impl core::fmt::Display for BucketError {
    fn fmt(&self, formatter: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        match self {
            Self::BucketIndexOutOfRange { bucket, length } => {
                write!(
                    formatter,
                    "bucket {bucket} outside array of length {length}"
                )
            }
            Self::NodeIndexOutOfRange { index, length } => {
                write!(formatter, "node {index} outside array of length {length}")
            }
        }
    }
}

impl core::error::Error for BucketError {}

/// Links a node at the head of one bucket chain.
///
/// The node's previous successor becomes the new successor of the node.
///
/// # Errors
///
/// Returns `BucketError` when the bucket or node index is out of range.
///
/// # Panics
///
/// Does not panic; every index is bounds-guarded before use.
pub fn link_head(
    buckets: &mut [Option<u32>],
    bucket: usize,
    node: u32,
    hash_next: &mut [Option<u32>],
) -> Result<(), BucketError> {
    let bucket_len = buckets.len();
    if bucket >= bucket_len {
        return Err(BucketError::BucketIndexOutOfRange {
            bucket,
            length: bucket_len,
        });
    }
    let node_len = hash_next.len();
    if node as usize >= node_len {
        return Err(BucketError::NodeIndexOutOfRange {
            index: node,
            length: node_len,
        });
    }
    let old_head = buckets[bucket];
    hash_next[node as usize] = old_head;
    buckets[bucket] = Some(node);
    Ok(())
}

/// Removes one node from a bucket chain when present.
///
/// The bucket must already be the bucket for the node's hash.
///
/// # Errors
///
/// Returns `BucketError` when the bucket or any visited successor index is
/// out of range.
///
/// # Panics
///
/// Does not panic; every index is bounds-guarded before use.
pub fn find_and_unlink(
    buckets: &mut [Option<u32>],
    bucket: usize,
    target: u32,
    hash_next: &mut [Option<u32>],
) -> Result<bool, BucketError> {
    let bucket_len = buckets.len();
    if bucket >= bucket_len {
        return Err(BucketError::BucketIndexOutOfRange {
            bucket,
            length: bucket_len,
        });
    }
    let node_len = hash_next.len();
    let mut current = buckets[bucket];
    let mut previous: Option<u32> = None;
    while let Some(index) = current {
        if index as usize >= node_len {
            return Err(BucketError::NodeIndexOutOfRange {
                index,
                length: node_len,
            });
        }
        if index == target {
            let successor = hash_next[index as usize];
            match previous {
                Some(prev) => hash_next[prev as usize] = successor,
                None => buckets[bucket] = successor,
            }
            hash_next[index as usize] = None;
            return Ok(true);
        }
        previous = Some(index);
        current = hash_next[index as usize];
    }
    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn link_head_and_lookup_chain() {
        let mut buckets = [None, None, None];
        let mut next = [None, None, None];
        link_head(&mut buckets, 1, 0, &mut next).unwrap();
        link_head(&mut buckets, 1, 2, &mut next).unwrap();
        assert_eq!(buckets[1], Some(2));
        assert_eq!(next[2], Some(0));
        assert_eq!(next[0], None);
    }

    #[test]
    fn find_and_unlink_middle() {
        let mut buckets = [None, None];
        let mut next = [None, None, None];
        for node in [0u32, 1, 2] {
            link_head(&mut buckets, 0, node, &mut next).unwrap();
        }
        // Chain is 2 -> 1 -> 0.
        assert!(find_and_unlink(&mut buckets, 0, 1, &mut next).unwrap());
        assert_eq!(buckets[0], Some(2));
        assert_eq!(next[2], Some(0));
        assert!(!find_and_unlink(&mut buckets, 0, 1, &mut next).unwrap());
    }

    #[test]
    fn find_and_unlink_head() {
        let mut buckets = [None];
        let mut next = [None, None];
        link_head(&mut buckets, 0, 0, &mut next).unwrap();
        link_head(&mut buckets, 0, 1, &mut next).unwrap();
        assert!(find_and_unlink(&mut buckets, 0, 1, &mut next).unwrap());
        assert_eq!(buckets[0], Some(0));
    }

    #[test]
    fn unlink_missing_returns_false() {
        let mut buckets = [None];
        let mut next = [None];
        assert!(!find_and_unlink(&mut buckets, 0, 0, &mut next).unwrap());
    }

    #[test]
    fn bucket_out_of_range_negative() {
        let mut buckets = [None];
        let mut next = [None];
        assert_eq!(
            link_head(&mut buckets, 9, 0, &mut next),
            Err(BucketError::BucketIndexOutOfRange {
                bucket: 9,
                length: 1
            })
        );
    }

    #[test]
    fn node_out_of_range_negative() {
        let mut buckets = [None, None];
        let mut next = [None, None];
        assert_eq!(
            link_head(&mut buckets, 0, 7, &mut next),
            Err(BucketError::NodeIndexOutOfRange {
                index: 7,
                length: 2
            })
        );
    }
}
