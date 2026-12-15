# Alpine Post · 3D

From the repository root, run `spark examples/3d`. Hold **A** to collect a
parcel at the red station, then **D** to deliver it to the blue one. Arrows
or a left stick work too. Press **R** to restart.

Copy the folder and run `spark editor scenes/main.scene` from the copy.
Select **East Station**, change **Position X** from `4.6` to `3.2`, save
with **Ctrl+S** and press **Play**. The trip is shorter: `update` in
`main.luau` reads both stops directly from the scene. The script adds the
roofs and mountains when the game starts.

## Альпийская почта

Из корня репозитория запустите `spark examples/3d`. Удерживайте **A**, чтобы
забрать посылку у красной станции, затем **D**, чтобы отвезти её к синей.
Можно ехать стрелками или левым стиком. **R** начинает поездку заново.

Скопируйте папку и в копии выполните `spark editor scenes/main.scene`.
Выберите **East Station**, измените координату **X** позиции с `4.6` на
`3.2`, сохраните (**Ctrl+S**) и нажмите **Play**. Путь стал короче: функция
`update` в `main.luau` берёт координаты станций из сцены. Крыши и горы
добавляет скрипт при запуске.
