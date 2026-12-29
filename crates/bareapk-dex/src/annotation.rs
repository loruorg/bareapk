use crate::class::ClassDef;
use crate::error::{Error, Result};
use crate::file::Dex;
use crate::reader::Reader;
use crate::value::EncodedAnnotation;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Visibility {
    Build,
    Runtime,
    System,
}

#[derive(Clone, Copy, Debug)]
pub struct Annotation<'a> {
    pub visibility: Visibility,
    pub value: EncodedAnnotation<'a>,
}

/// The annotations of one element.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnnotationSet<'a> {
    data: &'a [u8],
    offsets: &'a [u8],
}

/// Where the annotations of a class and its members are.
#[derive(Clone, Copy, Debug, Default)]
pub struct AnnotationDirectory<'a> {
    data: &'a [u8],
    class_off: u32,
    fields: &'a [u8],
    methods: &'a [u8],
    params: &'a [u8],
}

fn u32_at(b: &[u8], i: usize) -> u32 {
    b.get(i..i + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

impl<'a> AnnotationSet<'a> {
    fn read(data: &'a [u8], off: u32) -> Result<Self> {
        if off == 0 {
            return Ok(AnnotationSet::default());
        }
        let mut r = Reader::new(data, off as usize, "annotation set");
        let size = r.u32()? as usize;
        Ok(AnnotationSet { data, offsets: r.bytes(size.checked_mul(4).ok_or_else(|| r.truncated())?)? })
    }

    pub fn len(&self) -> usize {
        self.offsets.len() / 4
    }

    pub fn is_empty(&self) -> bool {
        self.offsets.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = Result<Annotation<'a>>> + use<'a> {
        let data = self.data;
        self.offsets.as_chunks::<4>().0.iter().map(move |b| {
            let mut r = Reader::new(data, u32_at(b, 0) as usize, "annotation");
            let visibility = match r.u8()? {
                0 => Visibility::Build,
                1 => Visibility::Runtime,
                2 => Visibility::System,
                _ => return Err(r.invalid()),
            };
            Ok(Annotation { visibility, value: EncodedAnnotation::read(&mut r)? })
        })
    }
}

impl<'a> Dex<'a> {
    pub fn annotations(&self, class: &ClassDef) -> Result<AnnotationDirectory<'a>> {
        if class.annotations_off == 0 {
            return Ok(AnnotationDirectory::default());
        }
        let mut r = Reader::new(self.data(), class.annotations_off as usize, "annotation directory");
        let class_off = r.u32()?;
        let (fields, methods, params) = (r.u32()?, r.u32()?, r.u32()?);
        let mut part = |n: u32| match (n as usize).checked_mul(8) {
            Some(bytes) => r.bytes(bytes),
            None => Err(Error::Truncated { what: "annotation directory", offset: r.pos() }),
        };
        Ok(AnnotationDirectory {
            data: self.data(),
            class_off,
            fields: part(fields)?,
            methods: part(methods)?,
            params: part(params)?,
        })
    }
}

impl<'a> AnnotationDirectory<'a> {
    pub fn class(&self) -> Result<AnnotationSet<'a>> {
        AnnotationSet::read(self.data, self.class_off)
    }

    fn find(rows: &[u8], index: u32) -> u32 {
        rows.as_chunks::<8>().0.iter().find(|row| u32_at(*row, 0) == index).map_or(0, |row| u32_at(row, 4))
    }

    pub fn field(&self, index: u32) -> Result<AnnotationSet<'a>> {
        AnnotationSet::read(self.data, Self::find(self.fields, index))
    }

    pub fn method(&self, index: u32) -> Result<AnnotationSet<'a>> {
        AnnotationSet::read(self.data, Self::find(self.methods, index))
    }

    /// One set for each parameter that the compiler wrote down. It can be fewer than the method has.
    pub fn parameters(&self, method: u32) -> Result<Vec<AnnotationSet<'a>>> {
        let off = Self::find(self.params, method);
        if off == 0 {
            return Ok(Vec::new());
        }
        let mut r = Reader::new(self.data, off as usize, "parameter annotations");
        let size = r.u32()?;
        (0..size).map(|_| AnnotationSet::read(self.data, r.u32()?)).collect()
    }
}
