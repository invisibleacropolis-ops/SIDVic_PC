//! `f64` functions that work with and without `std`.
//!
//! With `std` these call the inherent `f64` methods (so results are identical to
//! upstream); without it they use `libm`. RC exponentials are prepared when clock
//! or component values change, rather than in the capacitor's per-cycle update.

#[cfg(not(any(feature = "std", feature = "libm")))]
compile_error!("sidv-core without `std` needs the `libm` feature (e.g. --features alloc,libm)");

macro_rules! unary {
    ($($name:ident => $libm:ident),* $(,)?) => {
        $(
            #[inline]
            #[allow(dead_code)] // some are only used by the EKV filter
            pub(crate) fn $name(x: f64) -> f64 {
                #[cfg(feature = "std")]
                {
                    x.$name()
                }
                #[cfg(not(feature = "std"))]
                {
                    libm::$libm(x)
                }
            }
        )*
    };
}

unary! {
    sqrt => sqrt,
    exp => exp,
    exp_m1 => expm1,
    ln => log,
    ln_1p => log1p,
    log10 => log10,
    sin => sin,
    cos => cos,
    tanh => tanh,
    ceil => ceil,
    round => round,
    floor => floor,
}

/// `x` to the power `y`.
#[inline]
#[allow(dead_code)]
pub(crate) fn pow(x: f64, y: f64) -> f64 {
    #[cfg(feature = "std")]
    {
        x.powf(y)
    }
    #[cfg(not(feature = "std"))]
    {
        libm::pow(x, y)
    }
}

/// Square without std or a general power function in the hot loop.
#[inline]
pub(crate) fn square(x: f64) -> f64 {
    x * x
}
