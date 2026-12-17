# Personas

Una persona le da personaje al "Brain" de DeskDive: cambia **cómo habla**, nunca **cómo opera** el escritorio. Al final de cada persona se agregan reglas fijas (`src/models/persona.rs`) que mantienen las llamadas a herramientas exactas, respetan las confirmaciones de seguridad y solo dan por terminado lo que las herramientas confirman.

## Uso

```sh
deskdive run --config personas/miss-minutes.toml
```

## Sección `[persona]` en cualquier archivo de routing

```toml
[persona]
file = "miss-minutes.md"   # relativo al .toml (máx. 32 KiB)
# prompt = "..."           # o el texto en línea (uno de los dos, no ambos)
voice = "Zephyr"           # voz predefinida de Gemini Live (opcional)
```

Dónde llega la persona en cada adaptador:

| Adaptador | Campo |
| --- | --- |
| `anthropic` | `system` de la Messages API |
| `openai-compat`, `deepseek-chat`, `ollama`, `cerebras` | primer mensaje con `role: "system"` |
| `openai-responses` | se añade a `instructions` |
| `gemini-live` | `systemInstruction` y `speechConfig` (voz) |

Sin la sección `[persona]`, las peticiones quedan igual que en DeskDive original.

## Compañero en pantalla (Windows)

Con `avatar = "<carpeta>"` en `[persona]`, el personaje aparece en la esquina inferior derecha, sobre la barra de tareas, y reacciona a lo que hace DeskDive:

| Estado del HUD | Animación |
| --- | --- |
| `Ready` | Respira y se balancea |
| `Listening` / editando comando | Se inclina, ondas de sonido |
| `Running` + pensando, localizando o verificando | Se mece, puntos de pensamiento |
| `Running` + clic, teclear, arrastrar o desplazar | Saltitos con estiramiento y aplastamiento |
| `Reviewing` (esperando tu Confirm) | Burbuja "!" pulsante |
| Termina una tarea | Celebra con destellos (1,8 s) |
| `Paused` / `Terminated` | Se atenúa, icono de pausa |

- `idle.png` es obligatorio. `listening.png`, `thinking.png`, `acting.png`, `reviewing.png`, `paused.png` y `celebrating.png` son opcionales; si falta uno, se usa `idle.png` con la animación de ese estado.
- PNG con fondo transparente. Las imágenes de más de 512 px se reducen al cargarse.
- `avatar_size` es la altura en píxeles lógicos (64–480, 160 por defecto); se multiplica por la escala de la pantalla.
- La ventana deja pasar los clics y está **excluida de las capturas**, así que el modelo nunca la ve.
- Si la carpeta falta o no tiene `idle.png`, DeskDive sigue funcionando sin el compañero.
- `personas/*/` está en `.gitignore`: el arte del personaje se queda en tu máquina.

Para ver todas las animaciones sin Windows:

```sh
cargo run --release --example avatar_preview -- personas/miss-minutes frames/
```

## Nota

Miss Minutes es un personaje de Marvel/Disney. Este archivo es una persona de fans para uso personal: no incluye imágenes ni diálogos de la serie.
