use std::sync::LazyLock;

use jiff::{Timestamp, ZonedDateTime, tz::TimeZone};

pub static BUILD_TIME: LazyLock<ZonedDateTime> = LazyLock::new(|| {
    Timestamp::from_second(env!("BUILD_TIME_UNIX").parse().unwrap())
        .unwrap()
        .to_zoned_datetime(TimeZone::UTC)
});
