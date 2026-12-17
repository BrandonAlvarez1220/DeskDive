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

### Ojos y boca vivos (`rig.toml`)

Un `rig.toml` opcional en la carpeta del avatar señala, en píxeles de `idle.png` original, dónde están los ojos y la boca. DeskDive no recorta nada: busca dentro de cada caja el blanco del ojo y la boca dibujados, los repinta y los anima.

```toml
# [izquierda, arriba, derecha, abajo]
eyes = [[86, 44, 132, 112], [156, 46, 205, 116]]
mouth = [113, 126, 167, 145]
```

- **Parpadeo**: cada 2–6 s, a veces doble, y al cambiar de estado. Los párpados toman el degradado de la piel que rodea al ojo.
- **Mirada**: saltos de mirada en reposo; arriba a un lado al pensar; hacia el punto exacto de cada clic, objetivo o arrastre cuando actúa, y hacia el botón pendiente en `Reviewing`. Ojos entrecerrados en pausa.
- **Boca**: se abre con el volumen real de la voz que suena por los altavoces (RMS de la salida de audio), con ataque rápido y cierre más lento, como una mandíbula. En silencio vuelve la sonrisa original.
### Brazo y manecillas

Más secciones en el mismo `rig.toml`. Cada `[[arm]]` es un brazo; se separa del cuerpo con un círculo (`body`), con un polígono calcado por la orilla del cuerpo (`outline`, para cuerpos que no son redondos) o con ambos:

```toml
[[arm]]                    # brazo levantado
area = [0, 0, 62, 108]     # caja del brazo
pivot = [52, 92]           # hombro, escondido detrás del cuerpo
body = [150, 105, 101]     # círculo del cuerpo: x, y, radio

[[arm]]                    # mano en la cadera
style = "hip"
area = [196, 108, 279, 200]
pivot = [245, 121]
shoulder = 6               # radio del hombro redondo que tapa la unión
outline = [[249, 108], [279, 108], [279, 200], [202, 200], ...]

[clock]
center = [145, 98]         # eje de las manecillas
radius = 78                # cara donde pueden dibujarse
```

- **Brazo levantado** (`style = "pointer"`, por defecto): todo lo que hay en la caja fuera del círculo del cuerpo se separa en su propia capa y gira desde el hombro; el cuerpo tapa la articulación. Se mece en reposo, se acerca a la cabeza al escuchar, golpetea al pensar, **apunta hacia donde DeskDive hace clic** al actuar, mueve el dedo ("ajá") esperando tu Confirm y saluda al celebrar.
- **Mano en la cadera** (`style = "hip"`): sólo se separa del cuerpo, nunca se mete en él. Se despega un poco al escuchar, **golpetea la cadera con impaciencia** mientras espera tu Confirm y aletea al celebrar.
- Calca el polígono justo del lado del brazo de la línea del cuerpo: si la línea queda partida, un pedazo se va con el brazo y se ve flotando.
- **Manecillas**: marcan la **hora local real**. Corren rápido al pensar y actuar, giran como locas al celebrar, se congelan en pausa y regresan desenrollándose a la hora real al terminar. Sólo se pintan sobre piel, así que pasan por debajo de ojos, boca y marcas.

- El rig sólo se aplica a `idle.png`; los otros PNG por estado se muestran tal cual.
- Si una caja no contiene lo que dice (ojo, boca, brazo o piel para las manecillas), el compañero se desactiva con un aviso en vez de dibujar algo raro.

Para ver todas las animaciones sin Windows:

```sh
cargo run --release --example avatar_preview -- personas/miss-minutes frames/
```

## Palabra de activación: "Miss Minutes"

Con `[wake]` en el TOML, DeskDive ignora el micrófono hasta que dices el nombre. Con un cerebro que recibe audio crudo (Gemini Live, la config de Miss Minutes), **no se envía audio hasta entonces**: la comparación es local. Con un transcriptor (`openai-transcription`), el audio sí se le sigue enviando para convertirlo a texto; sólo se descartan los comandos sin el nombre.

```sh
deskdive wake record --config personas/miss-minutes.toml   # 3 tomas de tu voz
deskdive wake test   --config personas/miss-minutes.toml   # distancias en vivo
deskdive run         --config personas/miss-minutes.toml
```

- Di "Miss Minutes, abre Spotify" de corrido: el cerebro recibe la frase completa, nombre incluido. La conversación sigue abierta sin repetir el nombre hasta que la tarea termina.
- Mientras ella habla no escucha su propio nombre (evita despertarse sola).
- Con un modelo que transcribe a texto (`openai-transcription`), basta `phrase`: se acepta "Miss Minutes, …", errores leves de transcripción ("Mis Minutos", "Misminutes") y el nombre solo seguido del comando en los 8 s siguientes. Con una tarea en curso, las correcciones habladas no necesitan el nombre.
- Si falta lo necesario (grabaciones para Gemini Live, frase para transcriptores), DeskDive no arranca en lugar de abrir el micrófono sin avisar.

**Cómo funciona.** Es el método clásico de palabra de activación personal (Raven de Rhasspy, Snowboy):

1. Cada grabación se recorta al habla y se convierte en una secuencia de **MFCC**: por cada 25 ms, el espectro (FFT) agrupado en 26 bandas de la escala mel (como oye el oído), en logaritmo y comprimido con una DCT a 12 coeficientes; más sus **deltas** (cómo cambian).
2. Se resta la media de cada coeficiente (**CMN**), que quita la "coloración" del micrófono y la habitación.
3. Cada 100 ms, si hay voz, los últimos ~0,7 s se comparan con cada grabación usando **DTW** (alineamiento temporal dinámico), que empareja los sonidos aunque hables más rápido o más lento. Si la distancia queda bajo `threshold`, despierta.

`threshold` es el compromiso entre falsos despertares y nombres no oídos: usa `wake test`, di el nombre y otras frases, y ponlo entre ambos grupos de números. Grabar 4–5 tomas en distintos tonos y distancias del micrófono lo hace más robusto.

## Con Claude Code (sin API keys)

En este modo **Claude Code es el cerebro**: DeskDive sólo le presta el escritorio (captura, clics, teclado) como servidor MCP y muestra a Miss Minutes en pantalla. No hay voz ni Gemini: le escribes a Claude Code.

1. Registra el servidor una vez (rutas absolutas):

   ```powershell
   claude mcp add --scope user --transport stdio deskdive -- C:\DeskDive\deskdive.exe mcp --config C:\DeskDive\personas\miss-minutes-claude.toml
   ```

2. Copia la personalidad como *output style* de Claude Code:

   ```powershell
   mkdir $env:USERPROFILE\.claude\output-styles -Force
   copy C:\DeskDive\personas\miss-minutes.output-style.md $env:USERPROFILE\.claude\output-styles\
   ```

3. Reinicia Claude Code (los estilos se leen al arrancar) y actívalo con `/output-style` → *Miss Minutes*, o pon `"outputStyle": "Miss Minutes"` en `%USERPROFILE%\.claude\settings.json` para que quede siempre.

**Por qué dos piezas.** Un servidor MCP sólo ofrece herramientas; no puede cambiar cómo habla el modelo que lo usa. Por eso `miss-minutes-claude.toml` (sin `prompt`) da el cuerpo y el escritorio, y el *output style* — que Claude Code añade a su propio system prompt — da la voz. Con `keep-coding-instructions: true` conserva sus instrucciones de programación: la personalidad cambia el tono, no la calidad técnica.

## Nota

Miss Minutes es un personaje de Marvel/Disney. Este archivo es una persona de fans para uso personal: no incluye imágenes ni diálogos de la serie.
