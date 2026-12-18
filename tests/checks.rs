#[cfg(test)]
#[macro_use]
#[path = "support/checks.rs"]
mod test_checks;

#[test]
fn fallible_checks_report_mismatches_and_evaluate_each_operand_once() -> std::io::Result<()> {
    let mut inputs = [1, 2, 3].into_iter();
    let mut compare = || -> std::io::Result<()> {
        check_eq!(inputs.next(), inputs.next(), "fixture {}", 42);
        Ok(())
    };
    let message = compare()
        .err()
        .ok_or_else(|| std::io::Error::other("mismatch passed"))?
        .to_string();
    if inputs.next() != Some(3)
        || !["Some(1)", "Some(2)", "fixture 42", file!()]
            .iter()
            .all(|part| message.contains(part))
    {
        return Err(std::io::Error::other(
            "lost comparison context or repeated evaluation",
        ));
    }
    fn unequal() -> std::io::Result<()> {
        check_ne!(1, 1);
        Ok(())
    }
    fn condition() -> std::io::Result<()> {
        check!(false);
        Ok(())
    }
    if unequal().is_ok() || condition().is_ok() {
        return Err(std::io::Error::other("failed assertion returned success"));
    }
    Ok(())
}
