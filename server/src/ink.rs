use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

#[derive(Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Tool {
    #[default]
    Pen,
    Highlighter,
    Arrow,
    Rect,
    Ellipse,
}
pub fn yellow() -> String {
    "#ffd34f".into()
}
pub fn normal_width() -> u8 {
    4
}
#[derive(Serialize)]
struct Stroke {
    id: Uuid,
    author: Uuid,
    tool: Tool,
    color: String,
    width: u8,
    points: Vec<[u16; 2]>,
    expires: u64,
}
#[derive(Default)]
pub struct Sheet {
    allowed: bool,
    pinned: bool,
    revision: u64,
    strokes: VecDeque<Stroke>,
}
fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

impl Sheet {
    pub fn snapshot(&mut self) -> Value {
        let at = now();
        self.strokes.retain(|s| s.expires == 0 || s.expires > at);
        json!({"revision":self.revision,"allowed":self.allowed,"pinned":self.pinned,"time":at,"strokes":self.strokes})
    }
    pub fn draw(
        &mut self,
        author: Uuid,
        tool: Tool,
        color: String,
        width: u8,
        points: Vec<[u16; 2]>,
    ) -> Result<Value> {
        ensure!(self.allowed, "El presentador no habilitó las anotaciones.");
        ensure!(
            (2..=128).contains(&points.len())
                && points.iter().flatten().all(|v| *v <= 1000)
                && (1..=12).contains(&width)
                && color.len() == 7
                && color.starts_with('#')
                && color.as_bytes()[1..].iter().all(u8::is_ascii_hexdigit),
            "Trazo inválido."
        );
        let at = now();
        let stroke = Stroke {
            id: Uuid::new_v4(),
            author,
            tool,
            color,
            width,
            points,
            expires: if self.pinned { 0 } else { at + 12000 },
        };
        if self.strokes.len() == 80 {
            self.strokes.pop_front();
        }
        self.strokes.push_back(stroke);
        self.revision += 1;
        Ok(json!({"revision":self.revision,"time":at,"stroke":self.strokes.back()}))
    }
    pub fn control(&mut self, author: Uuid, owner: bool, operation: &str) -> Result<Option<Value>> {
        match operation {
            "allow" | "disable" | "pin" | "fade" | "clear" => {
                ensure!(owner, "Sólo el presentador puede cambiar su pantalla.");
                match operation {
                    "allow" => self.allowed = true,
                    "disable" => {
                        self.allowed = false;
                        self.strokes.clear();
                    }
                    "clear" => self.strokes.clear(),
                    "pin" => self.pinned = true,
                    "fade" => {
                        self.pinned = false;
                        let expires = now() + 12000;
                        for stroke in &mut self.strokes {
                            if stroke.expires == 0 {
                                stroke.expires = expires;
                            }
                        }
                    }
                    _ => unreachable!(),
                }
            }
            "undo" | "clear_mine" => {
                let at = now();
                self.strokes.retain(|s| s.expires == 0 || s.expires > at);
                let before = self.strokes.len();
                if operation == "undo" {
                    if let Some(i) = self.strokes.iter().rposition(|s| s.author == author) {
                        self.strokes.remove(i);
                    }
                } else {
                    self.strokes.retain(|s| s.author != author);
                }
                if self.strokes.len() == before {
                    return Ok(None);
                }
            }
            _ => anyhow::bail!("Acción de anotación desconocida."),
        }
        self.revision += 1;
        Ok(Some(self.snapshot()))
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_presenter_grants_permission_and_undo_keeps_other_authors() {
        let mut sheet = Sheet::default();
        let owner = Uuid::new_v4();
        let viewer = Uuid::new_v4();
        let draw =
            |s: &mut Sheet, user| s.draw(user, Tool::Pen, yellow(), 4, vec![[0, 0], [100, 100]]);
        assert!(draw(&mut sheet, viewer).is_err());
        assert!(sheet.control(viewer, false, "allow").is_err());
        sheet.control(owner, true, "allow").unwrap();
        sheet.control(owner, true, "pin").unwrap();
        draw(&mut sheet, owner).unwrap();
        draw(&mut sheet, viewer).unwrap();
        let state = sheet.control(viewer, false, "undo").unwrap().unwrap();
        assert_eq!(state["strokes"].as_array().unwrap().len(), 1);
        assert_eq!(state["strokes"][0]["expires"], 0);
        assert_eq!(state["strokes"][0]["author"], owner.to_string());
        // No-op undo / clear_mine should not broadcast.
        assert!(sheet.control(viewer, false, "undo").unwrap().is_none());
        assert!(sheet.control(viewer, false, "clear_mine").unwrap().is_none());
        // Switching from pin to fade should assign an expiration to previously pinned strokes.
        let faded = sheet.control(owner, true, "fade").unwrap().unwrap();
        assert!(faded["strokes"][0]["expires"].as_u64().unwrap() > 0);
        assert!(sheet.control(viewer, false, "clear").is_err());
        assert!(
            sheet.control(owner, true, "disable").unwrap().unwrap()["strokes"]
                .as_array()
                .unwrap()
                .is_empty()
        );
    }
}
