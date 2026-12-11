# oqish

Kunlik o'qish rejasini kuzatib boradigan Telegram bot. Rust'da yozilgan:
bitta kichik binar fayl, kam xotira, tashqi framework yo'q.

## Nima qiladi

- **Tugmali menyu** (`/menu`): bugun o'qidim, holatim, umumiy holat, ishtirokchilar, qo'shilish, yo'riqnoma, sozlamalar.
- **Har tong** (standart 06:00) har bir ishtirokchiga ismi bilan bugungi vazifasini yuboradi:
  necha sahifa, qaysi sahifadan qaysigacha, kechagi qarz bo'lsa uni ham, va iliq tilak bilan.
- **Kechqurun** (standart 20:00) bugun necha sahifa o'qilganini so'raydi — bir bosishda belgilanadi.
- Javob bo'lmasa, har N soatda qayta so'raydi (standart har 2 soatda, 23:00 gacha).
- Qaysi sahifaga kelinganini eslab qoladi, qancha qolganini va rejadan ortda yoki oldindaligini aytadi.
- Shaxsiy chatda ham, guruhda ham ishlaydi.

## Foydalanish

1. Admin: `/kitob 300` (kitob necha sahifa) → menyudagi **⚙️ Sozlamalar → 🎯 Reja**.
2. Har bir ishtirokchi: **➕ Qo'shilish** tugmasi. Oldin boshlagan bo'lsa: `/sahifa 120`.
3. Qolgani avtomatik: tongda vazifa, kechqurun so'rov.

## Buyruqlar

| Buyruq | Vazifasi |
|---|---|
| `/menu` | Asosiy menyu |
| `/oqidim 3` | Bugun 3 sahifa o'qidim (sonsiz — tugmalar chiqadi) |
| `/sahifa 120` | Hozirgi sahifani to'g'rilash |
| `/men` · `/holat` · `/ishtirokchilar` | Holatim / umumiy holat / ro'yxat |
| `/qoshil` · `/chiq` | Ro'yxatga kirish / chiqish |
| `/yordam` | Qanday ishlaydi |
| `/sozlash` | Sozlamalar menyusi (admin) |
| `/kitob 300` | Kitob hajmi (admin) |
| `/reja kun 30` · `/reja sahifa 5` | Reja (admin) |
| `/ertalab 06:00` · `/ertalab off` | Ertalabki xabar vaqti (admin) |
| `/vaqt 20:00` | Kechki so'rov vaqti (admin) |
| `/takror 2` | Qayta so'rash oralig'i, soat (admin) |
| `/tugash 23` | Shu soatdan keyin bugunga so'ramaslik (admin) |
| `/kun 3` | Bugun rejaning nechanchi kuni — umumiy jadval shundan hisoblanadi (admin) |
| `/zona +5` | Vaqt zonasi (admin) |

## Ishga tushirish

1. Telegram'da @BotFather → `/newbot` → token oling.
2. Yig'ib ishga tushiring:

   ```bash
   cargo build --release
   BOT_TOKEN=... ./target/release/oqish
   ```

   yoki Docker bilan:

   ```bash
   docker build -t oqish .
   docker run -d --restart=always -e BOT_TOKEN=... -v oqish-data:/data oqish
   ```

   Railway: `BOT_TOKEN` o'zgaruvchisini qo'shing va `/data` ga Volume ulang (ma'lumotlar saqlanib qolishi uchun).

   ```bash
   # (Railway uchun buyruq kerak emas)
   ```

3. Botga `/kitob`, keyin `/sozlash` yuboring.

| O'zgaruvchi | Standart | |
|---|---|---|
| `BOT_TOKEN` | — | BotFather bergan token (majburiy) |
| `DB_PATH` | `oqish.db` | SQLite fayli |

Eslatmalar o'z vaqtida ketishi uchun bot doim yoqiq turishi kerak (VPS yoki istalgan konteyner xizmati).

## Test

```bash
cargo test
```
