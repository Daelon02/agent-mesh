use attachment_codec::{attachment, DOC_ERROR};
use core_domain::{AppError, AppResult};
use pdf_extract::{dictionary, Document, Stream};

#[test]
fn text_pdf_preserves_the_original_attachment() -> AppResult<()> {
    let mut doc = Document::with_version("1.4");
    let pages = doc.new_object_id();
    let font = doc.add_object(dictionary! {
        "Type" => "Font", "Subtype" => "Type1", "BaseFont" => "Helvetica",
    });
    let contents = doc.add_object(Stream::new(
        dictionary! {},
        b"BT /F1 12 Tf 24 100 Td (Agent Mesh) Tj ET".to_vec(),
    ));
    let page = doc.add_object(dictionary! {
        "Type" => "Page", "Parent" => pages, "Contents" => contents,
        "MediaBox" => vec![0.into(), 0.into(), 300.into(), 200.into()],
        "Resources" => dictionary! { "Font" => dictionary! { "F1" => font } },
    });
    doc.objects.insert(
        pages,
        dictionary! { "Type" => "Pages", "Kids" => vec![page.into()], "Count" => 1 }.into(),
    );
    let root = doc.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages });
    doc.trailer.set("Root", root);
    let mut pdf = Vec::new();
    doc.save_to(&mut pdf)
        .map_err(|error| AppError::Validation(error.to_string()))?;

    let file = attachment("report.pdf".into(), pdf.clone())?;
    assert_eq!(file.body.text().map(str::trim), Some("Agent Mesh"));
    assert_eq!(file.body.original(), Some(pdf.as_slice()));
    Ok(())
}

#[test]
fn truncated_pdf_is_a_document_validation_error() {
    assert!(matches!(
        attachment("broken.pdf".into(), b"%PDF-1.4\n".to_vec()),
        Err(AppError::Validation(message)) if message == DOC_ERROR
    ));
}
