// Fixture for scripts/coverage_production.py counter tests.
pub fn covered_production() -> i32 {
    1
}

pub fn uncovered_production() -> i32 {
    2
}

pub fn partial_branch(flag: bool) -> i32 {
    if flag {
        3
    } else {
        4
    }
}

#[cfg(test)]
mod first_tests {
    #[test]
    fn covers_partial_branch_taken() {
        assert_eq!(super::covered_production(), 1);
        assert_eq!(super::partial_branch(true), 3);
    }
}

#[cfg(test)]
mod second_tests {
    #[test]
    fn covers_second_test_module() {
        assert!(true);
    }
}

pub fn production_after_tests() -> i32 {
    5
}
