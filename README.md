# oqish

Kunlik o'qish rejasini kuzatib boradigan Telegram bot. Rust'da yozilgan:
bitta kichik binar fayl, kam xotira, tashqi framework yo'q.

## Nima qiladi

- Kitob hajmi va reja belgilanadi: **N kunda tugatish** yoki **kuniga N sahifa**.
- Har kuni belgilangan vaqtda bugun necha sahifa o'qilganini so'raydi (tugmalar bilan).
- Javob bo'lmasa, har N soatda qayta so'raydi (standart: 20:00 dan boshlab har 2 soatda, 23:00 gacha).
- Qaysi sahifaga kelinganini eslab qoladi, qancha qolganini va rejadan ortda yoki oldindaligini aytadi.
- Shaxsiy chatda ham, guruhda ham ishlaydi.

## Buyruqlar

| Buyruq | Vazifasi |
|---|---|
| `/kitob 300` | Kitob necha sahifa |
| `/sozlash` | Rejani tugma bilan tanlash |
| `/reja kun 30` · `/reja sahifa 5` | Rejani yozib belgilash |
| `/vaqt 20:00` | Kunlik eslatma vaqti |
| `/takror 2` | Javob bo'lmasa necha soatda qayta so'rash (0 — so'ramaslik) |
| `/tugash 23` | Shu soatdan keyin bugunga so'ramaslik |
| `/zona +5` | Vaqt zonasi (UTC dan farq) |
| `/qoshil` · `/chiq` | Ro'yxatga kirish / chiqish |
| `/oqidim 3` | Bugun 3 sahifa o'qidim |
| `/sahifa 120` | Hozirgi sahifani to'g'rilash |
| `/men` · `/holat` | O'z holatim / umumiy holat |
| `/qaytadan` | Kitob tugagach yangidan boshlash |

Guruhda sozlash buyruqlarini faqat adminlar bera oladi. Eslatmaga javob qilib son yozish ham hisobga olinadi.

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
