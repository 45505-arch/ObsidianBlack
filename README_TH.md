# ObsidianBlack 2.0 (Strict Black-Only Chess Engine)

บอทหมากรุกภาษา Rust ที่เล่นเฉพาะฝ่ายดำ พร้อม PEXT/Magic Bitboards, AVX2/AVX-512 NNUE, Lock-Free Lazy SMP และรองรับ En Croissant เต็มรูปแบบ

## วิธีสร้างไฟล์ `obsidian_black.exe`

### วิธีที่ 1: สร้างบน Windows ในคลิกเดียว (แนะนำ)
1. ติดตั้ง Rust จาก https://rustup.rs/ (หรือเปิด PowerShell พิมพ์ `winget install Rustlang.Rustup`)
2. แตกไฟล์ `.zip` นี้
3. ดับเบิลคลิกไฟล์ `build_exe.bat`
4. จะได้ไฟล์ `obsidian_black.exe` อยู่ในโฟลเดอร์เดียวกันทันที

### วิธีที่ 2: สร้าง `.exe` บนคลาวด์ด้วย GitHub (ไม่ต้องลง Rust ในเครื่อง)
1. สร้าง Repository ใหม่บน GitHub แล้วอัปโหลดไฟล์ทั้งหมดในโฟลเดอร์นี้ขึ้นไป
2. ไปที่แท็บ **Actions** -> เลือก **Build ObsidianBlack Windows EXE** -> กด **Run workflow**
3. รอประมาณ 1-2 นาที แล้วดาวน์โหลดไฟล์ `obsidian_black.exe` จากส่วน **Artifacts**

## วิธีนำไปรันบน En Croissant
1. เปิดโปรแกรม **En Croissant** -> เมนู **Engines** (รูปชิป/สมองด้านซ้าย) -> กด **Add New** -> เลือก **Local**
2. เลือกไฟล์ `obsidian_black.exe` แล้วกดเพิ่ม
3. ในหน้า Settings ของเอนจิน สามารถตั้งค่า `Threads`, `Hash`, `EvalFile` (ไฟล์ NNUE `.bin` หากมี), และ `BookPath` ได้
4. เวลาเริ่มเกม (Play) **ต้องเลือกให้ตัวคุณเล่นฝ่ายขาว (White)** เพื่อให้ ObsidianBlack เล่นฝ่ายดำ (Black)
