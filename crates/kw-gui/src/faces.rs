//! Pictures of the people and organizations that own the repositories, from GitHub.
//!
//! The only thing the window fetches from the network. It asks for a public picture and tells nothing but the owner's name.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use gpui::{Global, Image, ImageFormat};
use kw_core::forge::Forge;

const HOST: &str = "github.com";
/// People change their pictures rarely.
const FRESH: Duration = Duration::from_secs(7 * 24 * 3600);
/// After this time an owner without a picture, or a computer without a network, gets another chance.
const RETRY: Duration = Duration::from_secs(3600);
const LARGEST: usize = 1 << 20;

type Find = dyn Fn(&str) -> Option<Vec<u8>> + Send + Sync;

/// Finds the picture of an owner. Blocks. Without one of these, as in tests, there are no pictures.
#[derive(Clone)]
pub struct Faces(pub Arc<Find>);

impl Global for Faces {}

/// Whose picture stands for this repository. Only names GitHub gives out become part of an address or of a file name.
pub fn owner_of(forge: &Forge) -> Option<String> {
    let is_name = |name: &str| {
        !name.is_empty()
            && name.len() <= 60
            && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    };
    (forge.host == HOST && is_name(&forge.owner)).then(|| forge.owner.to_ascii_lowercase())
}

/// None when it is not a picture.
pub fn picture(bytes: Vec<u8>) -> Option<Arc<Image>> {
    let format = match bytes.as_slice() {
        [0x89, b'P', b'N', b'G', ..] => ImageFormat::Png,
        [0xff, 0xd8, 0xff, ..] => ImageFormat::Jpeg,
        [b'G', b'I', b'F', b'8', ..] => ImageFormat::Gif,
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => ImageFormat::Webp,
        _ => return None,
    };
    Some(Arc::new(Image::from_bytes(format, bytes)))
}

/// Keeps what `fetch` finds in a folder. An empty file means that there was nothing.
pub fn kept(folder: PathBuf, fetch: impl Fn(&str) -> Option<Vec<u8>> + Send + Sync + 'static) -> Faces {
    Faces(Arc::new(move |owner| {
        let file = folder.join(owner);
        let old = std::fs::read(&file).ok();
        let age = std::fs::metadata(&file).and_then(|about| about.modified()).ok();
        let age = age.and_then(|written| SystemTime::now().duration_since(written).ok());
        let lasts = if old.as_ref().is_some_and(|old| !old.is_empty()) { FRESH } else { RETRY };
        let found = |bytes: Vec<u8>| Some(bytes).filter(|bytes| !bytes.is_empty());
        if old.is_some() && age.is_some_and(|age| age < lasts) {
            return old.and_then(found);
        }
        let new = fetch(owner).or(old).unwrap_or_default();
        // Without a copy it is fetched again the next time.
        let _ = write(&file, &new);
        found(new)
    }))
}

/// Another window never reads half a picture.
fn write(file: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let folder = file.parent().ok_or(ErrorKind::InvalidInput)?;
    std::fs::create_dir_all(folder)?;
    let new = file.with_extension("new");
    std::fs::write(&new, bytes)?;
    std::fs::rename(new, file)
}

/// `curl` is part of macOS and of nearly every Linux, and knows the proxies and certificates of this computer.
fn fetch(owner: &str) -> Option<Vec<u8>> {
    let largest = LARGEST.to_string();
    let limits = ["--proto", "=https", "--max-time", "10", "--max-redirs", "3", "--max-filesize", &largest];
    let mut command = Command::new("curl");
    // Without `-q` its own settings could add a password or write a file.
    command.args(["-q", "-fsSL"]).args(limits);
    command.arg(format!("https://{HOST}/{owner}.png?size=64"));
    let output = command.stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    (output.status.success() && output.stdout.len() <= LARGEST).then_some(output.stdout)
}

/// Those of GitHub, with copies in this folder.
pub fn from_github(folder: PathBuf) -> Faces {
    kept(folder, fetch)
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use rstest::rstest;

    use super::*;

    #[rstest]
    #[case::organization("github.com", "Acme-Shop", Some("acme-shop"))]
    #[case::other_host("gitlab.com", "acme", None)]
    #[case::folder_above("github.com", "..", None)]
    fn given_repository_when_looking_for_a_picture_then_only_names_of_github_are_asked_for(
        #[case] host: &str,
        #[case] owner: &str,
        #[case] expected: Option<&str>,
    ) {
        // Given
        let forge = Forge { host: host.into(), owner: owner.into(), repo: "shop".into() };

        // When
        let found = owner_of(&forge);

        // Then
        assert_eq!(found.as_deref(), expected);
    }

    #[rstest]
    #[case::found(Some(b"picture".to_vec()))]
    #[case::nothing_there(None)]
    fn given_owner_that_was_looked_up_when_looking_again_then_the_network_is_left_alone(
        #[case] there: Option<Vec<u8>>,
    ) {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let asked = Arc::new(AtomicUsize::new(0));
        let (count, answer) = (asked.clone(), there.clone());
        let faces = kept(folder.path().join("faces"), move |_| {
            count.fetch_add(1, Ordering::SeqCst);
            answer.clone()
        });

        // When
        let found = [(faces.0)("acme"), (faces.0)("acme")];

        // Then
        assert_eq!(found, [there.clone(), there]);
        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn given_old_picture_when_the_network_is_gone_then_it_is_still_shown() {
        // Given
        let folder = tempfile::tempdir().unwrap();
        let file = folder.path().join("acme");
        std::fs::write(&file, b"old").unwrap();
        let long_ago = SystemTime::now() - 2 * FRESH;
        std::fs::File::options().write(true).open(&file).unwrap().set_modified(long_ago).unwrap();

        // When
        let found = (kept(folder.path().to_owned(), |_| None).0)("acme");

        // Then
        assert_eq!(found.as_deref(), Some(b"old".as_slice()));
    }

    #[test]
    fn given_page_instead_of_a_picture_when_reading_it_then_there_is_none() {
        // Given
        let page = b"<html>Sign in to this network</html>".to_vec();

        // When
        let picture = picture(page);

        // Then
        assert!(picture.is_none());
    }
}
