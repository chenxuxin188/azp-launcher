//! Who a program was signed by (Authenticode), as Windows itself checks it.

use crate::i18n::tr;
use crate::t;
use anyhow::{bail, Result};
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Security::Cryptography::{szOID_ORGANIZATION_NAME, CertGetNameStringW, CERT_NAME_ATTR_TYPE};
use windows_sys::Win32::Security::WinTrust::*;

/// The organization whose signature `file` carries, if that signature is
/// good: nothing it covers was changed, and Windows trusts who vouches for
/// the signer. The caller keeps `file` open so that nobody else can write to
/// it, and reads what it wants of it through the same handle: what was
/// checked is then what is used.
pub fn organization(file: &File, path: &Path) -> Result<String> {
    let name = crate::util::wide(path);
    let mut info: WINTRUST_FILE_INFO = unsafe { std::mem::zeroed() };
    info.cbStruct = std::mem::size_of::<WINTRUST_FILE_INFO>() as u32;
    info.pcwszFilePath = name.as_ptr();
    info.hFile = file.as_raw_handle();
    let mut data: WINTRUST_DATA = unsafe { std::mem::zeroed() };
    data.cbStruct = std::mem::size_of::<WINTRUST_DATA>() as u32;
    data.dwUIChoice = WTD_UI_NONE;
    // Not asked whether the certificate was withdrawn: that takes a server
    // which cannot be reached from everywhere, and no answer would be a no.
    data.fdwRevocationChecks = WTD_REVOKE_NONE;
    data.dwUnionChoice = WTD_CHOICE_FILE;
    data.Anonymous.pFile = &mut info;
    data.dwStateAction = WTD_STATEACTION_VERIFY;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let mut check = |data: &mut WINTRUST_DATA| unsafe { WinVerifyTrust(std::ptr::null_mut(), &mut action, (data as *mut WINTRUST_DATA).cast()) };
    let verdict = check(&mut data);
    let signer = if verdict == 0 { unsafe { signer(&data) } } else { None };
    // Lets go of what the check has kept for the question above.
    data.dwStateAction = WTD_STATEACTION_CLOSE;
    check(&mut data);
    if verdict != 0 {
        bail!("{}", t!("文件的数字签名无效（0x{}）", format!("{:08X}", verdict)));
    }
    match signer {
        Some(signer) => Ok(signer),
        None => bail!(tr("无法读取文件的签名者")),
    }
}

/// # Safety
/// `data` is of a check that was done and not closed yet.
unsafe fn signer(data: &WINTRUST_DATA) -> Option<String> {
    let found = WTHelperGetProvSignerFromChain(WTHelperProvDataFromStateData(data.hWVTStateData).as_mut()?, 0, 0, 0).as_ref()?;
    // The first of the chain is the signer's own.
    let own = found.pasCertChain.as_ref().filter(|_| found.csCertChain > 0)?.pCert;
    let mut text = [0u16; 256];
    let n = CertGetNameStringW(own, CERT_NAME_ATTR_TYPE, 0, szOID_ORGANIZATION_NAME.cast(), text.as_mut_ptr(), text.len() as u32);
    // The count has the zero at the end in it: 1 is no name.
    (n > 1).then(|| String::from_utf16_lossy(&text[..n as usize - 1]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_signature_is_good_only_for_what_was_signed() {
        // Signed in the file itself; most of Windows is signed in a list beside it.
        let real = Path::new(&std::env::var("SystemRoot").unwrap()).join("System32\\ntdll.dll");
        assert_eq!(organization(&File::open(&real).unwrap(), &real).unwrap(), "Microsoft Corporation");

        let copy = std::env::temp_dir().join(format!("promilia-signer-{}.dll", std::process::id()));
        let mut bytes = std::fs::read(&real).unwrap();
        let middle = bytes.len() / 2;
        bytes[middle] ^= 1;
        std::fs::write(&copy, bytes).unwrap();
        let changed = organization(&File::open(&copy).unwrap(), &copy);
        std::fs::remove_file(&copy).unwrap();
        assert!(changed.is_err(), "{:?}", changed);

        let unsigned = std::env::current_exe().unwrap();
        assert!(organization(&File::open(&unsigned).unwrap(), &unsigned).is_err());
    }
}
