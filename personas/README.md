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

## Nota

Miss Minutes es un personaje de Marvel/Disney. Este archivo es una persona de fans para uso personal: no incluye imágenes ni diálogos de la serie.
