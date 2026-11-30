use super::*;

#[test]
fn a_small_upload_is_one_escape_code_with_the_placement_of_the_placeholders() {
    let mut out = Vec::new();
    upload(&mut out, 7, b"\x89PNG", 3, 2);
    assert_eq!(out, b"\x1b_Ga=T,U=1,f=100,q=2,i=7,p=1,c=3,r=2,m=0;iVBORw==\x1b\\");
}

#[test]
fn a_large_upload_goes_in_chunks_of_4096_bytes_and_the_last_one_ends_it() {
    // 3073 bytes give 4100 bytes of base64: a full chunk and a chunk of 4.
    let png = vec![0xff; 3073];
    let mut out = Vec::new();
    upload(&mut out, 7, &png, 3, 2);
    let first = b"\x1b_Ga=T,U=1,f=100,q=2,i=7,p=1,c=3,r=2,m=1;";
    assert!(out.starts_with(first));
    let rest = &out[first.len() + 4096..];
    assert_eq!(rest, b"\x1b\\\x1b_Gm=0;/w==\x1b\\");
    assert!(out[first.len()..first.len() + 4096].iter().all(|&byte| byte == b'/'));
}

#[test]
fn a_new_size_replaces_the_placement_and_a_delete_frees_the_image() {
    let mut out = Vec::new();
    place(&mut out, 7, 40, 10);
    delete(&mut out, 7);
    assert_eq!(
        out,
        b"\x1b_Ga=p,U=1,q=2,i=7,p=1,c=40,r=10\x1b\\\x1b_Ga=d,d=I,q=2,i=7\x1b\\"
    );
}
