//! Fallible counterparts to the standard assertions for Result-returning tests.
//! Evaluate operands once and format diagnostics only on failure. The enclosing
//! function returns the error so fixture cleanup and the test harness still run.

#[macro_export]
macro_rules! check {
    (@message) => { "" };
    (@message $($arg:tt)+) => { format_args!(" — {}", format_args!($($arg)+)) };
    (@fail $description:expr $(, $($arg:tt)*)?) => {
        Err(std::io::Error::other(format!(
            "{}:{}: {}{}", file!(), line!(), $description,
            $crate::check!(@message $($($arg)*)?)
        )))?
    };
    ($condition:expr $(, $($arg:tt)*)?) => {
        if !$condition {
            $crate::check!(@fail concat!("failed: ", stringify!($condition)) $(, $($arg)*)?)
        }
    };
}

#[macro_export]
macro_rules! check_eq {
    ($left:expr, $right:expr $(, $($arg:tt)*)?) => {{
        match (&$left, &$right) {
            (left, right) if !(left == right) => {
                $crate::check!(@fail format_args!("expected equality, left {left:?}, right {right:?}") $(, $($arg)*)?)
            }
            _ => {}
        }
    }};
}

#[macro_export]
macro_rules! check_ne {
    ($left:expr, $right:expr $(, $($arg:tt)*)?) => {{
        match (&$left, &$right) {
            (left, right) if left == right => {
                $crate::check!(@fail format_args!("expected different values, both {left:?}") $(, $($arg)*)?)
            }
            _ => {}
        }
    }};
}
