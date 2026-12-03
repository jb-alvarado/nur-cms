pub use crate::api::password_reset::deliver_queued_password_reset;
pub use crate::db::handles::mail_queue::enqueue;

pub const COMMENT_NOTIFICATION_TARGET: &str = "cms:comment-notification";
pub const PASSWORD_RESET_TARGET: &str = "cms:password-reset";
