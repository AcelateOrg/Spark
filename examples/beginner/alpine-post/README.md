# Alpine Post

Pick up a parcel with a cable car. Hold **A** to reach the red station, then
**D** to deliver it to the blue one. The arrows or left stick work too.
Look for **Parcel delivered!** Press **R** to restart.

1. Copy this folder as `AlpinePost`. From the copy, run `spark .` to play.
2. Run `spark editor scenes/main.scene`. Select **East Station**, change
   **Position X** from `4.6` to `3.2`, save with **Ctrl+S** and press **Play**.
   The ride is shorter: `update` in `main.luau` reads each stop's position
   from the scene. The script adds the roofs and mountains at startup.
3. Run `spark build . --out ../AlpinePost-build` and open the exported
   `AlpinePost` executable.

## Альпийская почта

Удерживайте **A**, чтобы забрать посылку у красной станции, затем **D**,
чтобы отвезти её к синей. Можно ехать стрелками или левым стиком.
**Parcel delivered!** означает, что посылка доставлена. **R** начинает поездку заново.

1. Скопируйте папку под именем `AlpinePost`. Из копии запустите игру: `spark .`.
2. Выполните `spark editor scenes/main.scene`. Выберите **East Station**,
   измените координату **X** позиции с `4.6` на `3.2`, сохраните (**Ctrl+S**)
   и нажмите **Play**. Путь стал короче: функция `update` в `main.luau`
   берёт координаты станций из сцены. Крыши и горы добавляет скрипт при запуске.
3. Выполните `spark build . --out ../AlpinePost-build` и откройте
   исполняемый файл `AlpinePost` из этой папки.
