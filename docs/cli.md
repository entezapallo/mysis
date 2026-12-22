# CLI de control

```sh
mysis [DIR]                       # attach (DIR por defecto: cwd)
mysis attach [DIR] [-w WS] [-f FILE]
mysis launch [DIR] [-w WS] [--preset P] [--title T] [--terminal CMD] [--file FILE]
mysis --window [DIR]              # TUI en su propia ventana (se desprende de la terminal)
mysis ls [--json]                 # sesiones vivas
mysis kill [DIR] [--force]         # apagar la sesión de DIR
mysis help
mysis --version
mysis --server                    # interno: daemon de la sesión
```
