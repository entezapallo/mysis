# Consola R

La salida de texto plano se colorea con un lexer de R (strings, números,
constantes, fechas, comentarios, keywords) usando los roles del `theme.toml`.
Lo que ya trae ANSI de Ark se respeta tal cual.

| Tecla | Acción |
|---|---|
| `Enter` | Ejecutar (o responder al prompt) |
| Texto | Escribir |
| `←/→`, `Home/End` | Mover cursor |
| `Backspace` / `Delete` | Borrar |
| `↑/↓` | Historial |
| `Tab` | Completion: objetos del Environment, historial y comandos `:` (popup; `Tab`/`Shift+Tab` o `↑/↓` ciclan, `Enter` acepta, `Esc` cierra). Sin candidatos inserta espacios |
| `?tema` + `Enter` | Abrir Help del tema |
| `Ctrl+L` | Limpiar consola |
| `i` o `Insert` (en Normal) | Entrar a Insert para escribir |
| `Esc` (en Insert) | Volver a Normal |
| `v` / `y` / `Y` (en Normal) | Copiar líneas del output (OSC 52) |
| `View(expr)` | Abre el DataViewer de Mysis en vez de mandarlo al kernel |
| `?tema()`, `?pkg::tema` | Se normaliza a `tema` antes de buscar ayuda |
| `Ctrl+C` | Interrumpir si el kernel está ocupado |
| `Esc` | Interrumpir si hay ejecución en curso |

---
