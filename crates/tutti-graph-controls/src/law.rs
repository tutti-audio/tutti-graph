//! The laws a control input can follow, and which units each one fits.

use tutti_dsp_interpolation::Offset;
use tutti_units::{
    Amplitude, BeatDuration, Bpm, CompressionRatio, Drive, FrequencyRatio, Gain, HoldFactor, Hz,
    Metres, ModulationIndex, NonNegativeHz, PlaybackRate, PositiveHz, Q, Quantity, Seconds, Speed,
    StretchFactor,
};

/// How a control input moves a value, as a type: [`LinearLaw`], [`OctaveLaw`] or [`DecibelLaw`].
///
/// [`Control::declare`](crate::Control::declare) takes one, and accepts it only for a unit it
/// [fits](Fits). No other type implements this.
///
/// # Examples
///
/// ```
/// use tutti_graph_controls::{ControlLaw, OctaveLaw, Offset};
///
/// assert_eq!(OctaveLaw::OFFSET, Offset::Octaves);
/// ```
pub trait ControlLaw: Copy + sealed::Sealed {
    /// The same law as a value.
    const OFFSET: Offset;
}

/// The input is added to the value, in the value's own unit: [`Offset::Linear`].
///
/// It fits every unit. It is the one for a unit that is already a logarithm, such as
/// [`Db`](tutti_units::Db) or [`Semitones`](tutti_units::Semitones).
///
/// See [`ControlLaw`] for an example.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LinearLaw;

/// Each 1.0 on the input doubles the value: [`Offset::Octaves`].
///
/// It fits a unit where twice the number is twice as much, such as [`Hz`] or [`Seconds`].
///
/// See [`ControlLaw`] for an example.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OctaveLaw;

/// The input is a gain in decibels, by which the value is multiplied: [`Offset::Decibels`].
///
/// It fits a linear gain, such as [`Amplitude`]. A value that is itself in decibels takes
/// [`LinearLaw`]: that adds decibels to decibels.
///
/// See [`ControlLaw`] for an example.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DecibelLaw;

mod sealed {
    pub trait Sealed {}
    impl Sealed for super::LinearLaw {}
    impl Sealed for super::OctaveLaw {}
    impl Sealed for super::DecibelLaw {}
}

impl ControlLaw for LinearLaw {
    const OFFSET: Offset = Offset::Linear;
}

impl ControlLaw for OctaveLaw {
    const OFFSET: Offset = Offset::Octaves;
}

impl ControlLaw for DecibelLaw {
    const OFFSET: Offset = Offset::Decibels;
}

/// A law that fits the unit `U`: an input that follows it moves a value in `U` as the law says.
///
/// [`LinearLaw`] fits every unit. [`OctaveLaw`] and [`DecibelLaw`] fit the units of
/// [`tutti_units`] that they suit, and a unit of your own that you implement this for: one that
/// doubles, or takes a gain, as described on the law.
///
/// # Examples
///
/// A unit of your own that may be moved in octaves:
///
/// ```
/// use tutti_graph_controls::{Fits, OctaveLaw};
/// use tutti_units::Quantity;
///
/// #[derive(Clone, Copy)]
/// struct GrainsPerSecond(f64);
///
/// impl Quantity for GrainsPerSecond {
///     fn get(self) -> f64 {
///         self.0
///     }
/// }
///
/// impl Fits<GrainsPerSecond> for OctaveLaw {}
/// ```
///
/// A value in decibels is not multiplied by a gain, so this does not compile:
///
/// ```compile_fail,E0277
/// use tutti_graph_controls::{Control, DecibelLaw, Ports};
/// use tutti_param::Param;
/// use tutti_units::Db;
///
/// let mut ports = Ports::new();
/// let level = Param::new(Db::new(-6.0));
/// Control::declare(&mut ports, level, DecibelLaw, Db::new(-60.0)..=Db::new(0.0));
/// ```
#[diagnostic::on_unimplemented(
    message = "`{Self}` does not fit a control in `{U}`",
    note = "`LinearLaw` fits every unit and adds in the unit itself, as decibels to decibels; \
            `OctaveLaw` needs a unit where twice the number is twice as much, and `DecibelLaw` a \
            linear gain"
)]
pub trait Fits<U: Quantity>: ControlLaw {}

impl<U: Quantity> Fits<U> for LinearLaw {}

macro_rules! fits {
    ($law:ty: $($unit:ty),+) => {
        $(impl Fits<$unit> for $law {})+
    };
}

fits!(OctaveLaw: Amplitude, BeatDuration, Bpm, CompressionRatio, Drive, FrequencyRatio, Gain,
    HoldFactor, Hz, Metres, ModulationIndex, NonNegativeHz, PlaybackRate, PositiveHz, Q, Seconds,
    Speed, StretchFactor);
fits!(DecibelLaw: Amplitude, Gain);
