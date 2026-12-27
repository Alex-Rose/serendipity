//! Everything that touches MongoDB. The rest of the server calls these methods
//! and never writes a query itself.

mod links;
mod migrations;
mod reservations;
mod screenshots;
mod sessions;
mod users;

use bson::{Document, doc};
use mongodb::{
    Client, Collection, Database, IndexModel, bson,
    error::{ErrorKind, WriteFailure},
    gridfs::GridFsBucket,
    options::{GridFsBucketOptions, IndexOptions},
};

pub use self::{
    links::{CaptureStatus, ClaimOutcome, Link, LinkContent, LinkEdit, LinkPreview},
    reservations::Reservation,
    screenshots::Screenshot,
    sessions::Session,
    users::User,
};

type Result<T> = mongodb::error::Result<T>;

/// Cheap to clone: the driver's handles share one connection pool.
#[derive(Clone)]
pub struct Store {
    users: Collection<User>,
    sessions: Collection<Session>,
    links: Collection<Link>,
    reservations: Collection<Reservation>,
    screenshots: GridFsBucket,
}

impl Store {
    /// Connects, and creates the indexes that are missing.
    pub async fn connect(uri: &str) -> Result<Self> {
        let client = Client::with_uri_str(uri).await?;
        let db = client.default_database().unwrap_or_else(|| client.database("test"));
        migrations::run(&db).await?;
        create_indexes(&db).await?;
        Ok(Self {
            users: db.collection("users"),
            sessions: db.collection("sessions"),
            links: db.collection("links"),
            reservations: db.collection("addReservations"),
            screenshots: db.gridfs_bucket(GridFsBucketOptions::builder().bucket_name("screenshots".to_owned()).build()),
        })
    }
}

async fn create_indexes(db: &Database) -> Result<()> {
    let index = |keys: Document, options: IndexOptions| IndexModel::builder().keys(keys).options(options).build();
    let plain = || IndexOptions::default();
    let unique = || IndexOptions::builder().unique(true).build();
    let sparse = || IndexOptions::builder().sparse(true).build();
    let unique_sparse = || IndexOptions::builder().unique(true).sparse(true).build();
    // Documents are removed once the date in the field has passed.
    let expires = || IndexOptions::builder().expire_after(std::time::Duration::ZERO).build();

    let indexes = [
        (
            "users",
            vec![
                index(doc! { "username": 1 }, unique()),
                index(doc! { "slug": 1 }, unique()),
                index(doc! { "addToken": 1 }, unique_sparse()),
            ],
        ),
        ("sessions", vec![index(doc! { "expiresAt": 1 }, expires())]),
        (
            "links",
            vec![
                index(doc! { "userId": 1, "urlKey": 1 }, unique()),
                index(doc! { "userId": 1, "dateAdded": -1 }, plain()),
                index(doc! { "captureStatus": 1, "dateAdded": 1 }, sparse()),
            ],
        ),
        (
            "addReservations",
            vec![index(doc! { "userId": 1, "_id": 1 }, plain()), index(doc! { "expiresAt": 1 }, expires())],
        ),
        ("screenshots.files", vec![index(doc! { "filename": 1, "metadata.userId": 1 }, plain())]),
    ];
    for (collection, models) in indexes {
        db.collection::<Document>(collection).create_indexes(models).await?;
    }
    Ok(())
}

/// Turns "that would break a unique index" into `Ok(false)`: an answer, not a failure.
fn unless_duplicate<T>(result: Result<T>) -> Result<bool> {
    match result {
        Ok(_) => Ok(true),
        Err(error) if is_duplicate_key(&error) => Ok(false),
        Err(error) => Err(error),
    }
}

fn is_duplicate_key(error: &mongodb::error::Error) -> bool {
    const DUPLICATE_KEY: i32 = 11000;
    match error.kind.as_ref() {
        ErrorKind::Write(WriteFailure::WriteError(error)) => error.code == DUPLICATE_KEY,
        ErrorKind::Command(error) => error.code == DUPLICATE_KEY,
        _ => false,
    }
}
