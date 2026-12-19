use crate::util::try_metadata;
use anyhow::Context;
use anyhow::anyhow;
use anyhow::bail;
use anyhow::ensure;
use clap::Parser;
use glob::glob;
use std::fs::File;
use std::io::BufReader;
use std::io::Read;
use std::io::Seek;
use std::io::SeekFrom;
use std::io::Write;
use std::path::Path;
use std::path::PathBuf;

const ENCRYPTERATOR_MAGIC: &[u8] = b"ART\0ENCRYPTER100FREE\0VERSION\0\0\0\0";

#[derive(Debug, Parser)]
#[command(about = "Decrypt a file")]
pub struct Options {
    #[arg(long = "input", short = 'i', help = "A file to decrypt")]
    pub input: Vec<PathBuf>,

    #[arg(long = "glob-input", help = "A glob of input files to decrypt")]
    pub glob_input: Vec<String>,

    #[arg(long = "output", short = 'o', help = "The output folder")]
    pub output: PathBuf,

    #[arg(
        long = "preserve-tree-root",
        help = "Preserve input tree structure, with the given root"
    )]
    pub preserve_tree_root: Option<PathBuf>,
}

/// Interface inspired by mv.
/// See: https://man7.org/linux/man-pages/man1/mv.1p.html
pub fn exec(options: Options) -> anyhow::Result<()> {
    let mut inputs = options.input;
    for input in options.glob_input {
        let iter = glob(&input)?;
        for input in iter {
            let input = input?;

            inputs.push(input);
        }
    }

    ensure!(!inputs.is_empty(), "Need at least 1 input");

    let output_metadata = try_metadata(&options.output)
        .with_context(|| format!("Failed to stat \"{}\"", options.output.display()))?;

    // If the output is a directory, use the vector impl.
    match output_metadata {
        Some(metadata) if metadata.is_dir() => {
            return exec_vector(
                &inputs,
                &options.output,
                options.preserve_tree_root.as_deref(),
            );
        }
        Some(_) | None => {}
    }

    if inputs.len() == 1 {
        let input = &inputs[0];

        // For file destinations or non-existent destinations
        // We filter out directory outputs earlier.
        exec_scalar(input, &options.output)
    } else {
        // We can't use the scalar impl since there must be more than 1 input.
        // We can't use the vector impl since the target output is either a file or does not exist.
        // Assume the user wanted to use the vector impl for error, since there is more than 1 input.
        Err(anyhow!(
            "\"{}\" is not a directory or does not exist",
            options.output.display()
        ))
    }
}

fn exec_scalar(input: &Path, output: &Path) -> anyhow::Result<()> {
    decrypt_single_file(input, output)
}

fn normalize(path: &Path) -> PathBuf {
    path.components().filter(|c| *c != std::path::Component::CurDir).collect()
}

fn exec_vector(
    inputs: &[PathBuf],
    output: &Path,
    preserve_tree_root: Option<&Path>,
) -> anyhow::Result<()> {
    let preserve_tree_root = preserve_tree_root.map(normalize);
    
    for input in inputs.iter() {
        let input_file_name = input
            .file_name()
            .with_context(|| format!("Failed to get file name from \"{}\"", input.display()))?;

        let output = {
            let mut path = output.to_path_buf();
            match preserve_tree_root.as_ref() {
                Some(root) => {
                    path.push(input.strip_prefix(root).unwrap_or(input_file_name.as_ref()));
                }
                None => {
                    path.push(input_file_name);
                }
            };
            path.set_extension("png");
            path
        };

        if let Some(parent) = output.parent() {
            std::fs::create_dir_all(parent)?;
        }

        decrypt_single_file(input, &output)?;
    }

    Ok(())
}

fn decrypt_single_file(input: &Path, output: &Path) -> anyhow::Result<()> {
    let output_metadata =
        try_metadata(output).with_context(|| format!("Failed to stat \"{}\"", output.display()))?;

    if output_metadata.is_some() {
        bail!(
            "Output path \"{}\" exists, refusing to overwrite",
            output.display()
        );
    }

    let file =
        File::open(input).with_context(|| format!("Failed to open \"{}\"", input.display()))?;

    let mut file = BufReader::new(file);
    let mut magic = vec![0; ENCRYPTERATOR_MAGIC.len()];
    file.read_exact(&mut magic)?;
    file.seek(SeekFrom::Start(0))?;

    let output_tmp = output.with_added_extension("tmp");
    let mut writer = File::create(&output_tmp)
        .with_context(|| format!("Failed to open \"{}\"", output_tmp.display()))?;
    if magic.starts_with(ENCRYPTERATOR_MAGIC) {
        let mut reader = encrypterator::Reader::new(file);
        reader.read_magic().context("Invalid header")?;
        reader.guess_key()?;
        println!(
            "Key for \"{}\": Indeterminate, file encrypted with encrypterator",
            input.display()
        );

        std::io::copy(&mut reader, &mut writer)?;
    } else {
        let mut reader = rpgmvp::Reader::new(file);
        reader.read_header().context("Invalid header")?;
        let key = reader.extract_key().context("Failed to extract key")?;
        let key_hex = base16ct::lower::encode_string(&key);
        println!("Key for \"{}\": {}", input.display(), key_hex);

        std::io::copy(&mut reader, &mut writer)?;
    }

    writer.flush()?;
    writer.sync_all()?;
    std::fs::rename(&output_tmp, output)?;

    Ok(())
}
