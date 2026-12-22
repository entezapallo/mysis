# Teclas globales

Se evalúan antes que las teclas de la vista enfocada.

| Tecla | Acción |
|---|---|
| `:` | Abre la consola de comandos (salvo en contextos de texto: editor en Interact, consola R, terminal interactiva, input de instalación de paquetes, búsqueda) |
| `Alt+←↑→↓` | Mueve el foco entre paneles |
| `Alt+Supr` y luego `←/→` | Vista anterior/siguiente del panel |
| `Alt+Supr` y luego `↑/↓` | Primera/última vista del panel |
| `Alt+e` | Environment (y refresca) |
| `Alt+f` | Files |
| `Alt+o` | Plots |
| `Alt+h` | History |
| `Alt+p` | Packages |
| `Alt+v` | Viewer del editor enfocado |
| `Alt+g` | Graveyard |
| `Alt+d` | Diagnostics |
| `Alt+j` | Jobs |
| `Alt+b` | Debug |
| `Alt+t` | Terminal |
| `Alt+H` | Help |
| `Esc` | Cierra popups (completion, hover, búsqueda) / cancela |

En **Terminal interactiva** `Alt+letra` se manda al PTY (readline usa `Alt+b/f/d`);
para cambiar de vista ahí usa `:` o `Alt+Supr`. `Alt+flechas` mueve el foco y
devuelve el modo a Normal.

---
