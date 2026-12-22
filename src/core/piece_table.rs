//! Piece table persistente: backing inmutable (archivo original) + add-buffer
//! (texto insertado). Editar no copia el documento entero: solo se parten y
//! agregan piezas. El árbol augmentado (O(log n)) llega en P2; esta base usa un
//! vector de piezas con búsqueda lineal, suficiente para el esqueleto y los tests.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Backing,
    Add,
}

#[derive(Clone, Copy, Debug)]
struct Piece {
    source: Source,
    start: usize,
    len: usize,
}

impl Piece {
    fn end(&self) -> usize {
        self.start + self.len
    }
}

#[derive(Clone, Debug, Default)]
pub struct PieceTable {
    backing: Vec<u8>,
    add: Vec<u8>,
    pieces: Vec<Piece>,
    len: usize,
}

impl PieceTable {
    pub fn from_bytes(backing: Vec<u8>) -> Self {
        let len = backing.len();
        let pieces = if len == 0 {
            Vec::new()
        } else {
            vec![Piece {
                source: Source::Backing,
                start: 0,
                len,
            }]
        };
        Self {
            backing,
            add: Vec::new(),
            pieces,
            len,
        }
    }

    pub fn from_text(text: impl Into<String>) -> Self {
        Self::from_bytes(text.into().into_bytes())
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Bytes del documento lógico (materializa; para tests y guardado).
    pub fn to_string(&self) -> String {
        let mut out = Vec::with_capacity(self.len);
        for piece in &self.pieces {
            let src = match piece.source {
                Source::Backing => &self.backing,
                Source::Add => &self.add,
            };
            out.extend_from_slice(&src[piece.start..piece.end()]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        for piece in &self.pieces {
            let src = match piece.source {
                Source::Backing => &self.backing,
                Source::Add => &self.add,
            };
            out.extend_from_slice(&src[piece.start..piece.end()]);
        }
        out
    }

    /// Inserta `text` en `offset` (bytes, límite de carácter UTF-8).
    pub fn insert(&mut self, offset: usize, text: &str) {
        assert!(offset <= self.len, "offset fuera de rango");
        assert!(!text.is_empty());
        let piece_index = self.split_at(offset);
        let add_start = self.add.len();
        self.add.extend_from_slice(text.as_bytes());
        self.pieces.insert(
            piece_index,
            Piece {
                source: Source::Add,
                start: add_start,
                len: text.len(),
            },
        );
        self.len += text.len();
    }

    /// Elimina `count` bytes a partir de `offset`.
    pub fn remove(&mut self, offset: usize, count: usize) {
        if count == 0 {
            return;
        }
        assert!(offset + count <= self.len, "rango fuera de rango");
        let start_index = self.split_at(offset);
        let end_index = self.split_at(offset + count);
        for piece in self.pieces.drain(start_index..end_index) {
            self.len -= piece.len;
        }
    }

    pub fn replace(&mut self, offset: usize, count: usize, text: &str) {
        self.remove(offset, count);
        if !text.is_empty() {
            self.insert(offset, text);
        }
    }

    /// Asegura una frontera de pieza en `offset` y devuelve el índice de pieza
    /// que empieza justo ahí.
    fn split_at(&mut self, offset: usize) -> usize {
        let mut acc = 0;
        for i in 0..self.pieces.len() {
            let piece = self.pieces[i];
            if offset == acc {
                return i;
            }
            if offset < acc + piece.len {
                let local = offset - acc;
                self.pieces[i].len = local;
                self.pieces.insert(
                    i + 1,
                    Piece {
                        source: piece.source,
                        start: piece.start + local,
                        len: piece.len - local,
                    },
                );
                return i + 1;
            }
            acc += piece.len;
        }
        self.pieces.len()
    }

    /// Cuenta de piezas (para tests de fragmentación).
    pub fn piece_count(&self) -> usize {
        self.pieces.len()
    }

    /// Compacta: una sola pieza sobre un backing nuevo con el contenido actual.
    pub fn compact(&mut self) {
        let bytes = self.to_bytes();
        *self = Self::from_bytes(bytes);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn insert_in_middle() {
        let mut pt = PieceTable::from_text("hola mundo");
        pt.insert(4, ",");
        assert_eq!(pt.to_string(), "hola, mundo");
        assert_eq!(pt.len(), 11);
    }

    #[test]
    fn insert_at_edges() {
        let mut pt = PieceTable::from_text("abc");
        pt.insert(0, "<");
        pt.insert(4, ">");
        assert_eq!(pt.to_string(), "<abc>");
    }

    #[test]
    fn remove_spanning_pieces() {
        let mut pt = PieceTable::from_text("0123456789");
        pt.insert(5, "XYZ");
        assert_eq!(pt.to_string(), "01234XYZ56789");
        pt.remove(3, 6); // "4XYZ5"
        assert_eq!(pt.to_string(), "0126789");
    }

    #[test]
    fn remove_everything() {
        let mut pt = PieceTable::from_text("abc");
        pt.insert(1, "XX");
        pt.remove(0, pt.len());
        assert_eq!(pt.to_string(), "");
        assert!(pt.is_empty());
    }

    #[test]
    fn replace_range() {
        let mut pt = PieceTable::from_text("uno dos tres");
        pt.replace(4, 3, "DIEZ");
        assert_eq!(pt.to_string(), "uno DIEZ tres");
    }

    #[test]
    fn compact_keeps_content() {
        let mut pt = PieceTable::from_text("abc");
        pt.insert(1, "XY");
        pt.remove(0, 1);
        let before = pt.to_string();
        pt.compact();
        assert_eq!(pt.to_string(), before);
        assert_eq!(pt.piece_count(), 1);
    }

    #[test]
    fn utf8_offsets() {
        let mut pt = PieceTable::from_text("ñandú");
        pt.insert(2, "!");
        assert_eq!(pt.to_string(), "ñ!andú");
    }
}
