//! Delivery domain: Cairn package lifecycle, DAG Slurm execution, merge train
//! persistence, dynamic project catalog, and fleet repository census.

pub mod catalog;
pub mod fence;
pub mod graph;
pub mod lifecycle;
pub mod queue;
pub mod repos;

macro_rules! impl_coded_error_ctors {
    ($ty:ty { $( $fn_name:ident => $variant:ident ),+ $(,)? }) => {
        impl $ty {
            $(
                pub(super) fn $fn_name(code: &'static str, message: impl Into<String>) -> Self {
                    Self::$variant {
                        code,
                        message: message.into(),
                    }
                }
            )+
        }
    };
}
pub(crate) use impl_coded_error_ctors;
