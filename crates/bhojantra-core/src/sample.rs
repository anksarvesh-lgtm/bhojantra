//! Clean BHOJANTRA multi-outlet sample dataset (zero external brand
//! or secret data) so every operational workflow is interactive on first launch.

use crate::brand;
use crate::math::recalc_line;
use crate::models::*;
use crate::ops_models::*;

pub fn settings() -> AppSettings {
    AppSettings {
        app_name: brand::OUTLET_APP_NAME.into(),
        address: "Outside DDU University Gate, Gorakhpur, UP".into(),
        phone: "+917084311204".into(),
        tax_id: "".into(),
        fssai_no: "22726271000024".into(),
        currency_symbol: "₹".into(),
        currency_on_left: true,
        item_based_tax: false,
        tax_enabled: true,
        gst_cgst_sgst_split: true,
        cashbooks_enabled: true,
        room_reservations_enabled: true,
        tips_enabled: true,
        digital_menu_enabled: true,
        digital_menu_require_pin: true,
        digital_menu_verify_email: true,
        seating_pin_max_hours: 4,
        kds_delay_minutes: 12,
        kds_sound_enabled: true,
        kds_pin_enabled: true,
        kds_pin: "4829".into(),
        kds_url_token: "kds-live-9a4e2c".into(),
        totp_enabled: true,
        totp_secret: crate::security::generate_totp_base32_secret(),
        totp_verified: false,
        active_lang: "en".into(),
        rtl_enabled: false,
        demo_mode: true,
        reduced_motion: false,
        glass_intensity: 0.78,
        default_tax: TaxRule::default(),
        printer: PrinterProfile {
            name: "Counter Thermal 80".into(),
            transport: "LAN TCP (9100)".into(),
            connection: "192.168.1.50:9100".into(),
            paper_size: "80mm".into(),
            auto_print: true,
            display_logo: true,
            open_drawer_on_cash: true,
            online: true,
        },
        capabilities: OutletCapabilities::default(),
    }
}

pub fn outlets() -> Vec<Outlet> {
    vec![
        Outlet {
            id: "out-main".into(),
            code: "BJ-01".into(),
            name: "Campus Wali Coffee · DDU University".into(),
            city: "Gorakhpur".into(),
            address: "Outside DDU University Gate, Gorakhpur, Uttar Pradesh".into(),
            phone: "+917084311204".into(),
            gstin: "".into(),
            fssai: "22726271000024".into(),
            open_hhmm: "10:00".into(),
            close_hhmm: "23:00".into(),
            day_cutoff_minutes: 0,
            lat: 26.7485718,
            lng: 83.3806005,
            geofence_radius_m: 150.0,
            qr_secret: "cwc_ddu_qr_hmac_2026".into(),
            qr_active: true,
            is_franchise: false,
            royalty_pct: 0.0,
            active: true,
        },
        Outlet {
            id: "out-north".into(),
            code: "BJ-02".into(),
            name: "Campus Wali Coffee · BRD Medical College".into(),
            city: "Gorakhpur".into(),
            address: "Near BRD Medical College Road, Gorakhpur, Uttar Pradesh".into(),
            phone: "+918726292621".into(),
            gstin: "".into(),
            fssai: "22726271000024".into(),
            open_hhmm: "10:00".into(),
            close_hhmm: "02:00".into(),
            day_cutoff_minutes: 180,
            lat: 26.81133,
            lng: 83.397712,
            geofence_radius_m: 120.0,
            qr_secret: "cwc_brd_qr_hmac_2026".into(),
            qr_active: true,
            is_franchise: false,
            royalty_pct: 0.0,
            active: true,
        },
        Outlet {
            id: "out-west".into(),
            code: "BJ-03".into(),
            name: "Campus Wali Coffee · Betihata".into(),
            city: "Gorakhpur".into(),
            address: "Betihata, Gorakhpur, Uttar Pradesh".into(),
            phone: "+917084311204".into(),
            gstin: "".into(),
            fssai: "22726271000024".into(),
            open_hhmm: "10:00".into(),
            close_hhmm: "23:00".into(),
            day_cutoff_minutes: 0,
            lat: 26.7431975,
            lng: 83.3679099,
            geofence_radius_m: 120.0,
            qr_secret: "cwc_betihata_qr_hmac_2026".into(),
            qr_active: true,
            is_franchise: false,
            royalty_pct: 0.0,
            active: true,
        },
    ]
}

pub fn pickup_points() -> Vec<PickupPoint> {
    vec![
        PickupPoint { id: 1, outlet_id: "out-main".into(), name: "Front Express Window".into(), address: "100 Main Rd, Gate A".into(), phone: "+1 555 014 8210".into(), active: true },
        PickupPoint { id: 2, outlet_id: "out-main".into(), name: "Curbside Bay 2".into(), address: "100 Main Rd, Lot B".into(), phone: "+1 555 014 8211".into(), active: true },
        PickupPoint { id: 3, outlet_id: "out-north".into(), name: "Park Ave Kiosk".into(), address: "42 Park Ave Lobby".into(), phone: "+1 555 014 8212".into(), active: true },
    ]
}

pub fn categories() -> Vec<Category> {
    vec![
        Category { id: 1, name: "Coffee".into(), accent_rgb: [255, 120, 82], item_count: 3 },
        Category { id: 2, name: "Cold".into(), accent_rgb: [130, 192, 255], item_count: 2 },
        Category { id: 3, name: "Bites".into(), accent_rgb: [247, 157, 59], item_count: 4 },
        Category { id: 4, name: "Cookies & Add-ons".into(), accent_rgb: [61, 190, 112], item_count: 1 },
    ]
}

pub fn products() -> Vec<Product> {
    let gst5 = TaxRule { id: 1, title: "GST 5%".into(), rate: 5.0, is_vat: true, is_fixed: false, is_included: false };
    let addon = || vec![
        ModifierOption { id: 1, title: "Extra Cocoa Dust".into(), price: 10.0, cost: 3.0, qty: 1, checked: false },
        ModifierOption { id: 2, title: "Extra Strong Shot".into(), price: 20.0, cost: 6.0, qty: 1, checked: false },
        ModifierOption { id: 3, title: "Less Sugar".into(), price: 0.0, cost: 0.0, qty: 1, checked: false },
    ];
    let bite_mod = || vec![
        ModifierOption { id: 4, title: "Peri Peri Masala".into(), price: 15.0, cost: 4.0, qty: 1, checked: false },
        ModifierOption { id: 5, title: "Extra Cheese Dip".into(), price: 20.0, cost: 7.0, qty: 1, checked: false },
        ModifierOption { id: 6, title: "No Onion".into(), price: 0.0, cost: 0.0, qty: 1, checked: false },
    ];
    // Pure Veg Campus Wali Coffee Gorakhpur menu (counter prices editable in Menu Catalog)
    vec![
        Product { id: 1, uuid: "cwc-1".into(), sku: "CWC-101".into(), hsn_code: "2101".into(), category_id: 1, name: "Hot Beaten Coffee".into(), description: "Signature hand-beaten frothy hot coffee (Pure Veg)".into(), price: 40.0, cost: 12.0, is_veg: true, is_bar_type: true, is_bestseller: true, available: true, in_stock: 100, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![ProductVariant { id: 1, name: "Regular Cup".into(), price: 40.0, cost: 12.0, sku: "CWC-101-R".into() }, ProductVariant { id: 2, name: "Large Mug".into(), price: 60.0, cost: 18.0, sku: "CWC-101-L".into() }], modifiers: addon(), tint_rgb: [152, 92, 54] },
        Product { id: 2, uuid: "cwc-2".into(), sku: "CWC-102".into(), hsn_code: "2101".into(), category_id: 1, name: "Campus Wali Special Coffee".into(), description: "Dusted with cocoa & thick hand-beaten crema (Pure Veg)".into(), price: 60.0, cost: 18.0, is_veg: true, is_bar_type: true, is_bestseller: true, available: true, in_stock: 100, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: addon(), tint_rgb: [198, 92, 62] },
        Product { id: 3, uuid: "cwc-3".into(), sku: "CWC-201".into(), hsn_code: "2101".into(), category_id: 2, name: "Cold Coffee".into(), description: "Chilled Pure Veg Cold Coffee blended to thick froth".into(), price: 80.0, cost: 24.0, is_veg: true, is_bar_type: true, is_bestseller: true, available: true, in_stock: 80, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![ProductVariant { id: 3, name: "Regular".into(), price: 80.0, cost: 24.0, sku: "CWC-201-R".into() }, ProductVariant { id: 4, name: "Thick Large".into(), price: 110.0, cost: 34.0, sku: "CWC-201-L".into() }], modifiers: addon(), tint_rgb: [120, 74, 48] },
        Product { id: 4, uuid: "cwc-4".into(), sku: "CWC-301".into(), hsn_code: "2004".into(), category_id: 3, name: "French Fries".into(), description: "Crispy golden salted French Fries served hot (Pure Veg)".into(), price: 70.0, cost: 20.0, is_veg: true, is_bar_type: false, is_bestseller: true, available: true, in_stock: 60, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: bite_mod(), tint_rgb: [212, 152, 64] },
        Product { id: 5, uuid: "cwc-5".into(), sku: "CWC-302".into(), hsn_code: "1905".into(), category_id: 3, name: "Sandwich".into(), description: "Freshly toasted Pure Veg campus sandwich".into(), price: 60.0, cost: 20.0, is_veg: true, is_bar_type: false, is_bestseller: true, available: true, in_stock: 50, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: bite_mod(), tint_rgb: [188, 128, 72] },
        Product { id: 6, uuid: "cwc-6".into(), sku: "CWC-401".into(), hsn_code: "1905".into(), category_id: 4, name: "Cookies & Biscuits".into(), description: "Crisp butter cookies & campus tea-time biscuits (Pure Veg)".into(), price: 30.0, cost: 10.0, is_veg: true, is_bar_type: false, is_bestseller: false, available: true, in_stock: 90, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: vec![], tint_rgb: [194, 142, 92] },
        Product { id: 7, uuid: "cwc-7".into(), sku: "CWC-103".into(), hsn_code: "2101".into(), category_id: 1, name: "Masala Chai".into(), description: "Hot spiced campus tea (Pure Veg)".into(), price: 40.0, cost: 10.0, is_veg: true, is_bar_type: true, is_bestseller: false, available: true, in_stock: 100, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: addon(), tint_rgb: [165, 118, 76] },
        Product { id: 8, uuid: "cwc-8".into(), sku: "CWC-202".into(), hsn_code: "2101".into(), category_id: 2, name: "Cold Coffee + Ice Cream".into(), description: "Thick Cold Coffee topped with vanilla scoop (Pure Veg)".into(), price: 110.0, cost: 34.0, is_veg: true, is_bar_type: true, is_bestseller: true, available: true, in_stock: 40, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: addon(), tint_rgb: [140, 88, 56] },
        Product { id: 9, uuid: "cwc-9".into(), sku: "CWC-303".into(), hsn_code: "2004".into(), category_id: 3, name: "Peri Peri Fries".into(), description: "Crispy fries tossed in tangy peri peri spice (Pure Veg)".into(), price: 90.0, cost: 26.0, is_veg: true, is_bar_type: false, is_bestseller: true, available: true, in_stock: 45, image_path: String::new(), tax_rule: gst5.clone(), variants: vec![], modifiers: bite_mod(), tint_rgb: [204, 112, 58] },
        Product { id: 10, uuid: "cwc-10".into(), sku: "CWC-304".into(), hsn_code: "1905".into(), category_id: 3, name: "Cheese Grilled Sandwich".into(), description: "Melted cheese & veg grilled sandwich (Pure Veg)".into(), price: 90.0, cost: 28.0, is_veg: true, is_bar_type: false, is_bestseller: false, available: true, in_stock: 40, image_path: String::new(), tax_rule: gst5, variants: vec![], modifiers: bite_mod(), tint_rgb: [184, 118, 66] },
    ]
}

pub fn tables() -> Vec<ServiceTable> {
    vec![
        ServiceTable { id: 1, outlet_id: "out-main".into(), title: "T-01 Patio".into(), seats: 4, active: true, is_booked: true, seating_pin: Some("482915".into()), qr_token: "QR-T01-9F2A".into(), started_label: Some("14 min".into()), failed_attempts: 0, locked: false },
        ServiceTable { id: 2, outlet_id: "out-main".into(), title: "T-02 Window".into(), seats: 2, active: true, is_booked: true, seating_pin: Some("739204".into()), qr_token: "QR-T02-3B7D".into(), started_label: Some("31 min".into()), failed_attempts: 1, locked: false },
        ServiceTable { id: 3, outlet_id: "out-main".into(), title: "T-03 Center".into(), seats: 6, active: true, is_booked: false, seating_pin: None, qr_token: "QR-T03-8E1C".into(), started_label: None, failed_attempts: 0, locked: false },
        ServiceTable { id: 4, outlet_id: "out-main".into(), title: "T-04 Booth".into(), seats: 4, active: true, is_booked: true, seating_pin: Some("604821".into()), qr_token: "QR-T04-5C9A".into(), started_label: Some("8 min".into()), failed_attempts: 0, locked: false },
        ServiceTable { id: 5, outlet_id: "out-north".into(), title: "N-01 Terrace".into(), seats: 4, active: true, is_booked: false, seating_pin: None, qr_token: "QR-N01-1A4E".into(), started_label: None, failed_attempts: 0, locked: false },
        ServiceTable { id: 6, outlet_id: "out-west".into(), title: "W-01 Bar High".into(), seats: 2, active: true, is_booked: true, seating_pin: Some("915382".into()), qr_token: "QR-W01-7D2B".into(), started_label: Some("19 min".into()), failed_attempts: 0, locked: false },
    ]
}

pub fn guest_rooms() -> Vec<GuestRoom> {
    vec![
        GuestRoom { id: 1, outlet_id: "out-main".into(), name: "Suite 201 — Royal Dining".into(), room_type: "Private Suite".into(), capacity: 4, rate_per_slot: 140.0, slots: vec!["12:00–15:00".into(), "18:00–21:00".into(), "21:30–23:30".into()], active: true },
        GuestRoom { id: 2, outlet_id: "out-main".into(), name: "Lounge 204 — Boardroom".into(), room_type: "Event Room".into(), capacity: 12, rate_per_slot: 260.0, slots: vec!["09:00–12:00".into(), "13:00–16:00".into(), "17:00–21:00".into()], active: true },
        GuestRoom { id: 3, outlet_id: "out-north".into(), name: "Garden Room 102".into(), room_type: "Family Cabin".into(), capacity: 6, rate_per_slot: 120.0, slots: vec!["12:30–15:30".into(), "19:00–22:00".into()], active: true },
    ]
}

pub fn booking_sources() -> Vec<BookingSource> {
    vec![
        BookingSource { id: 1, title: "Walk-In".into(), commission_pct: 0.0, active: true },
        BookingSource { id: 2, title: "Direct Phone".into(), commission_pct: 0.0, active: true },
        BookingSource { id: 3, title: "Brand App".into(), commission_pct: 0.0, active: true },
        BookingSource { id: 4, title: "Partner OTA".into(), commission_pct: 12.0, active: true },
    ]
}

pub fn reservation_statuses() -> Vec<ReservationStatusDef> {
    vec![
        ReservationStatusDef { id: 1, title: "Pending".into(), color_tone: "warn".into() },
        ReservationStatusDef { id: 2, title: "Confirmed".into(), color_tone: "info".into() },
        ReservationStatusDef { id: 3, title: "Checked In".into(), color_tone: "ok".into() },
        ReservationStatusDef { id: 4, title: "Checked Out".into(), color_tone: "neutral".into() },
        ReservationStatusDef { id: 5, title: "Cancelled".into(), color_tone: "bad".into() },
    ]
}

pub fn reservations() -> Vec<RoomReservation> {
    vec![
        RoomReservation { id: 1, outlet_id: "out-main".into(), tracking: "RES-4021".into(), room_name: "Suite 201 — Royal Dining".into(), guest_name: "Maya Patel".into(), guest_phone: "+1 555 201 9912".into(), slot_label: "18:00–21:00".into(), source: "Direct Phone".into(), status: "Checked In".into(), checked_in: true, deposit: 50.0, balance: 90.0 },
        RoomReservation { id: 2, outlet_id: "out-main".into(), tracking: "RES-4022".into(), room_name: "Lounge 204 — Boardroom".into(), guest_name: "Liam Brooks".into(), guest_phone: "+1 555 442 7781".into(), slot_label: "13:00–16:00".into(), source: "Brand App".into(), status: "Confirmed".into(), checked_in: false, deposit: 100.0, balance: 160.0 },
        RoomReservation { id: 3, outlet_id: "out-north".into(), tracking: "RES-4023".into(), room_name: "Garden Room 102".into(), guest_name: "Noah Kim".into(), guest_phone: "+1 555 831 2004".into(), slot_label: "19:00–22:00".into(), source: "Partner OTA".into(), status: "Pending".into(), checked_in: false, deposit: 0.0, balance: 120.0 },
    ]
}

pub fn coupons() -> Vec<Coupon> {
    vec![
        Coupon { code: "WELCOME10".into(), pct_off: 10.0, max_discount: 10.0, min_order: 20.0, active: true },
        Coupon { code: "LUNCH15".into(), pct_off: 15.0, max_discount: 12.0, min_order: 25.0, active: true },
    ]
}

pub fn customers() -> Vec<Customer> {
    vec![
        Customer { id: 1, name: "Walk-in Guest".into(), phone: "-".into(), email: "-".into(), visits: 142, total_spent: 4210.0, credit_balance: 0.0 },
        Customer { id: 2, name: "Elena Cruz".into(), phone: "+1 555 901 3341".into(), email: "elena@example.com".into(), visits: 14, total_spent: 540.5, credit_balance: 0.0 },
        Customer { id: 3, name: "Devon Lee".into(), phone: "+1 555 612 8820".into(), email: "devon@example.com".into(), visits: 9, total_spent: 312.0, credit_balance: 25.0 },
    ]
}

pub fn expense_types() -> Vec<ExpenseType> {
    vec![
        ExpenseType { id: 1, title: "Dairy & Fresh Produce".into(), budget_monthly: 2400.0 },
        ExpenseType { id: 2, title: "Coffee & Dry Goods".into(), budget_monthly: 1800.0 },
        ExpenseType { id: 3, title: "Packaging & Disposables".into(), budget_monthly: 750.0 },
        ExpenseType { id: 4, title: "Utilities & Internet".into(), budget_monthly: 1100.0 },
        ExpenseType { id: 5, title: "Repairs & Maintenance".into(), budget_monthly: 600.0 },
    ]
}

fn make_line(id: u64, prod: &Product, qty: i32, ready: bool, note: &str) -> CartLine {
    let mut l = CartLine {
        line_id: id,
        product_id: prod.id,
        variant_name: prod.variants.first().map(|v| v.name.clone()),
        name: prod.name.clone(),
        sku: prod.sku.clone(),
        unit_price: prod.price,
        unit_cost: prod.cost,
        qty,
        modifiers: vec![],
        note: note.into(),
        is_ready: ready,
        is_bar_type: prod.is_bar_type,
        tax_rule: prod.tax_rule.clone(),
        sub_total: 0.0,
        sub_total_before_tax: 0.0,
        tax_amount: 0.0,
    };
    recalc_line(&mut l, false);
    l
}

pub fn orders(prods: &[Product]) -> Vec<OrderRecord> {
    let tax = TaxRule::default();
    vec![
        OrderRecord {
            id: 101, uuid: "ord-101".into(), outlet_id: "out-main".into(), tracking: "ORD-1041".into(), kot_no: "K-41".into(),
            order_type: OrderType::Dining, table_id: Some(1), table_label: Some("T-01 Patio".into()),
            pickup_point: None, delivery_address: None, delivery_rider: None, delivery_fee: 0.0, coupon_code: None,
            customer_name: "Elena Cruz".into(), customer_phone: "+919876543210".into(), chef_name: Some("Marcus".into()),
            items: vec![make_line(1, &prods[0], 1, true, "Well done crust"), make_line(2, &prods[3], 2, false, "Light ice")],
            discount_rate: 0.0, discount_is_percent: true, tip_amount: 3.0, tax_rule: tax.clone(),
            total_amount: 27.30, tax_amount: 1.30, refunded_amount: 0.0, note_for_chef: "Serve drinks first".into(),
            stage: KdsStage::New, paid: false, voided: false, payment_method: None, split_payments: vec![],
            razorpay_verified: false, elapsed_minutes: 9, is_digital_menu: true,
            online_source: OnlineOrderSource::QrMenu,
            lifecycle: crate::ledger_math::OrderLifecycle {
                version: 1,
                acceptance: crate::ledger_math::AcceptanceState::Pending,
                kot: crate::ledger_math::KotState::NotSent,
                billing: crate::ledger_math::BillingState::Unpaid,
                confirm_started: false,
            },
            temp_offline_id: None,
        },
        OrderRecord {
            id: 102, uuid: "ord-102".into(), outlet_id: "out-main".into(), tracking: "ORD-1042".into(), kot_no: "K-42".into(),
            order_type: OrderType::Delivery, table_id: None, table_label: None,
            pickup_point: None, delivery_address: Some("221 Oak Lane, Apt 4B".into()), delivery_rider: Some("R. Diaz".into()), delivery_fee: 2.50, coupon_code: None,
            customer_name: "Swiggy #8841".into(), customer_phone: "+919876500112".into(), chef_name: Some("Marcus".into()),
            items: vec![make_line(3, &prods[1], 1, false, ""), make_line(4, &prods[6], 1, false, "Extra aioli")],
            discount_rate: 0.0, discount_is_percent: true, tip_amount: 0.0, tax_rule: tax.clone(),
            total_amount: 26.13, tax_amount: 1.13, refunded_amount: 0.0, note_for_chef: "Seal bag".into(),
            stage: KdsStage::New, paid: true, voided: false, payment_method: Some(PaymentMethod::Swiggy),
            split_payments: vec![SplitPaymentLeg { method: PaymentMethod::Swiggy, amount: 26.13, reference: "SWG-8841".into(), refunded: 0.0 }],
            razorpay_verified: false, elapsed_minutes: 15, is_digital_menu: false,
            online_source: OnlineOrderSource::WalkIn,
            lifecycle: crate::ledger_math::OrderLifecycle::default(),
            temp_offline_id: None,
        },
        OrderRecord {
            id: 103, uuid: "ord-103".into(), outlet_id: "out-main".into(), tracking: "ORD-1043".into(), kot_no: "K-43".into(),
            order_type: OrderType::Takeaway, table_id: None, table_label: None,
            pickup_point: Some("Front Express Window".into()), delivery_address: None, delivery_rider: None, delivery_fee: 0.0, coupon_code: Some("WELCOME10".into()),
            customer_name: "Devon Lee".into(), customer_phone: "+919876500223".into(), chef_name: Some("Sora".into()),
            items: vec![make_line(5, &prods[4], 2, true, ""), make_line(6, &prods[8], 1, true, "Warm up")],
            discount_rate: 10.0, discount_is_percent: true, tip_amount: 1.5, tax_rule: tax.clone(),
            total_amount: 13.47, tax_amount: 0.64, refunded_amount: 0.0, note_for_chef: "".into(),
            stage: KdsStage::Ready, paid: true, voided: false, payment_method: Some(PaymentMethod::Upi),
            split_payments: vec![SplitPaymentLeg { method: PaymentMethod::Upi, amount: 14.97, reference: "RZP-pay_9821".into(), refunded: 0.0 }],
            razorpay_verified: true, elapsed_minutes: 6, is_digital_menu: false,
            online_source: OnlineOrderSource::WalkIn,
            lifecycle: crate::ledger_math::OrderLifecycle::default(),
            temp_offline_id: None,
        },
        OrderRecord {
            id: 104, uuid: "ord-104".into(), outlet_id: "out-north".into(), tracking: "ORD-2011".into(), kot_no: "K-11".into(),
            order_type: OrderType::Pickup, table_id: None, table_label: None,
            pickup_point: Some("Park Ave Kiosk".into()), delivery_address: None, delivery_rider: None, delivery_fee: 0.0, coupon_code: None,
            customer_name: "Priya Nair".into(), customer_phone: "+919876500334".into(), chef_name: Some("Kiran".into()),
            items: vec![make_line(7, &prods[5], 2, true, "")],
            discount_rate: 0.0, discount_is_percent: true, tip_amount: 0.0, tax_rule: tax,
            total_amount: 13.13, tax_amount: 0.63, refunded_amount: 0.0, note_for_chef: "".into(),
            stage: KdsStage::Completed, paid: true, voided: false, payment_method: Some(PaymentMethod::Zomato),
            split_payments: vec![SplitPaymentLeg { method: PaymentMethod::Zomato, amount: 13.13, reference: "ZMT-5520".into(), refunded: 0.0 }],
            razorpay_verified: false, elapsed_minutes: 24, is_digital_menu: false,
            online_source: OnlineOrderSource::WalkIn,
            lifecycle: crate::ledger_math::OrderLifecycle::default(),
            temp_offline_id: None,
        },
    ]
}

pub fn cashbook() -> CashBookState {
    CashBookState {
        is_open: true,
        day_locked: false,
        register_code: "REG-01".into(),
        opened_at: "08:05 IST".into(),
        opening_float: 250.0,
        cash_sales: 682.50,
        card_sales: 540.00,
        upi_sales: 718.40,
        swiggy_sales: 214.00,
        zomato_sales: 168.50,
        wallet_sales: 95.00,
        counted_cash_input: String::new(),
        variance_note: String::new(),
        entries: vec![
            CashEntry { id: 1, time: "09:40".into(), kind: CashEntryKind::Expense, category: "Dairy & Fresh Produce".into(), amount: 42.00, paid_to: "Green Farm Dairy".into(), reason: "Morning milk restock".into(), entered_by: "Alex Morgan".into(), status: ApprovalStatus::Approved, reverses_entry_id: None },
            CashEntry { id: 2, time: "12:10".into(), kind: CashEntryKind::OtherCashIn, category: "Change".into(), amount: 50.00, paid_to: "Safe Float".into(), reason: "Small bill exchange".into(), entered_by: "Samira Shah".into(), status: ApprovalStatus::Approved, reverses_entry_id: None },
            CashEntry { id: 3, time: "14:25".into(), kind: CashEntryKind::Expense, category: "Packaging & Disposables".into(), amount: 28.50, paid_to: "City Paper Co.".into(), reason: "Takeaway cups".into(), entered_by: "Samira Shah".into(), status: ApprovalStatus::Pending, reverses_entry_id: None },
        ],
    }
}

pub fn ingredients() -> Vec<Ingredient> {
    vec![
        Ingredient { id: 1, outlet_id: "out-main".into(), name: "Arabica Espresso Beans".into(), unit: "kg".into(), stock_qty: 2.4, alert_qty: 4.0, unit_cost: 18.5, expiry_date: "2027-03-15".into(), batch_no: "B-904".into() },
        Ingredient { id: 2, outlet_id: "out-main".into(), name: "Whole Barista Milk".into(), unit: "L".into(), stock_qty: 9.0, alert_qty: 12.0, unit_cost: 1.4, expiry_date: "2027-01-03".into(), batch_no: "M-221".into() },
        Ingredient { id: 3, outlet_id: "out-main".into(), name: "Fior di Latte".into(), unit: "kg".into(), stock_qty: 5.5, alert_qty: 3.0, unit_cost: 11.2, expiry_date: "2027-01-09".into(), batch_no: "C-118".into() },
        Ingredient { id: 4, outlet_id: "out-north".into(), name: "Arabica Espresso Beans".into(), unit: "kg".into(), stock_qty: 11.0, alert_qty: 4.0, unit_cost: 18.5, expiry_date: "2027-04-01".into(), batch_no: "B-908".into() },
        Ingredient { id: 5, outlet_id: "out-west".into(), name: "Oat Milk Tetra".into(), unit: "L".into(), stock_qty: 3.0, alert_qty: 8.0, unit_cost: 2.8, expiry_date: "2027-02-19".into(), batch_no: "O-441".into() },
    ]
}

pub fn suppliers() -> Vec<Supplier> {
    vec![
        Supplier { id: 1, name: "Highland Roasters".into(), contact: "N. Verma".into(), phone: "+1 555 771 0011".into(), email: "orders@highlandroast.example".into(), gstin: "09SUPPL1001A1Z1".into(), payment_terms: "Net 15".into(), payable_balance: 480.0 },
        Supplier { id: 2, name: "Green Farm Dairy".into(), contact: "S. Rao".into(), phone: "+1 555 771 0022".into(), email: "supply@greenfarm.example".into(), gstin: "09SUPPL1002A1Z9".into(), payment_terms: "Net 7".into(), payable_balance: 195.0 },
        Supplier { id: 3, name: "City Paper & Pack".into(), contact: "J. Cole".into(), phone: "+1 555 771 0033".into(), email: "pack@citypaper.example".into(), gstin: "09SUPPL1003A1Z7".into(), payment_terms: "Net 30".into(), payable_balance: 310.0 },
    ]
}

pub fn stock_movements() -> Vec<StockMovement> {
    vec![
        StockMovement { id: 1, outlet_id: "out-main".into(), ingredient: "Arabica Espresso Beans".into(), kind: StockMoveKind::SaleConsume, qty_delta: -0.8, unit: "kg".into(), reason: "Morning rush POS sales".into(), actor: "System".into(), time: "11:10".into() },
        StockMovement { id: 2, outlet_id: "out-north".into(), ingredient: "Arabica Espresso Beans".into(), kind: StockMoveKind::PurchaseIn, qty_delta: 10.0, unit: "kg".into(), reason: "PO-2026-44 received".into(), actor: "Kiran".into(), time: "09:15".into() },
    ]
}

pub fn stock_transfers() -> Vec<StockTransfer> {
    vec![
        StockTransfer { id: 1, code: "TRF-301".into(), from_outlet: "BJ-02 North".into(), to_outlet: "BJ-01 Main".into(), ingredient: "Arabica Espresso Beans".into(), qty: 3.0, unit: "kg".into(), status: TransferStatus::Pending, requested_by: "Alex Morgan".into(), updated_at: "14:00".into() },
        StockTransfer { id: 2, code: "TRF-302".into(), from_outlet: "BJ-01 Main".into(), to_outlet: "BJ-03 West".into(), ingredient: "Oat Milk Tetra".into(), qty: 6.0, unit: "L".into(), status: TransferStatus::Dispatched, requested_by: "Rohan Mehta".into(), updated_at: "15:20".into() },
    ]
}

pub fn purchase_orders() -> Vec<PurchaseOrder> {
    vec![
        PurchaseOrder { id: 1, po_number: "PO-2026-45".into(), outlet_id: "out-main".into(), supplier_name: "Highland Roasters".into(), item_summary: "12 kg Espresso Beans".into(), total_amount: 222.0, received: false, date: "2026-12-30".into() },
        PurchaseOrder { id: 2, po_number: "PO-2026-44".into(), outlet_id: "out-north".into(), supplier_name: "Green Farm Dairy".into(), item_summary: "40 L Barista Milk".into(), total_amount: 56.0, received: true, date: "2026-12-29".into() },
    ]
}

pub fn ledger() -> Vec<LedgerEntry> {
    vec![
        LedgerEntry { id: 1, outlet_id: "out-main".into(), date: "2026-12-30".into(), account: "4000 POS Sales".into(), description: "Daily settled orders (Cash/UPI/Card)".into(), debit: 0.0, credit: 2420.90, locked: false },
        LedgerEntry { id: 2, outlet_id: "out-main".into(), date: "2026-12-30".into(), account: "5100 Food & Beverage COGS".into(), description: "Recipe consumption & milk restock".into(), debit: 718.40, credit: 0.0, locked: false },
        LedgerEntry { id: 3, outlet_id: "out-main".into(), date: "2026-12-30".into(), account: "2100 GST Payable".into(), description: "Output CGST + SGST".into(), debit: 0.0, credit: 121.05, locked: false },
        LedgerEntry { id: 4, outlet_id: "out-north".into(), date: "2026-12-30".into(), account: "4000 POS Sales".into(), description: "North Park daily sales".into(), debit: 0.0, credit: 1480.00, locked: false },
    ]
}

pub fn budgets() -> Vec<BudgetLine> {
    vec![
        BudgetLine { id: 1, outlet_id: "out-main".into(), category: "Ingredients & COGS".into(), monthly_budget: 6500.0, actual_spent: 5420.0 },
        BudgetLine { id: 2, outlet_id: "out-main".into(), category: "Staff Payroll".into(), monthly_budget: 8200.0, actual_spent: 7850.0 },
        BudgetLine { id: 3, outlet_id: "out-main".into(), category: "Utilities & Ops".into(), monthly_budget: 1200.0, actual_spent: 1290.0 },
    ]
}

pub fn party_invoices() -> Vec<PartyInvoice> {
    vec![
        PartyInvoice { id: 1, outlet_id: "out-main".into(), party_name: "Highland Roasters".into(), invoice_no: "INV-HR-902".into(), is_payable: true, due_date: "2027-01-05".into(), amount: 480.0, settled: false },
        PartyInvoice { id: 2, outlet_id: "out-main".into(), party_name: "Green Farm Dairy".into(), invoice_no: "INV-GF-411".into(), is_payable: true, due_date: "2027-01-02".into(), amount: 195.0, settled: false },
        PartyInvoice { id: 3, outlet_id: "out-main".into(), party_name: "Corporate Catering Co.".into(), invoice_no: "AR-2026-88".into(), is_payable: false, due_date: "2027-01-10".into(), amount: 650.0, settled: false },
    ]
}

pub fn franchise_partners() -> Vec<FranchisePartner> {
    vec![
        FranchisePartner { id: 1, name: "A. Kapoor".into(), company: "North Park Foods LLP".into(), city: "North Park".into(), phone: "+1 555 312 9001".into(), email: "north@foods.example".into(), outlets_count: 1 },
        FranchisePartner { id: 2, name: "M. Alvarez".into(), company: "West Plaza Hospitality".into(), city: "West Plaza".into(), phone: "+1 555 312 9002".into(), email: "west@hosp.example".into(), outlets_count: 1 },
    ]
}

pub fn franchise_agreements() -> Vec<FranchiseAgreement> {
    vec![
        FranchiseAgreement { id: 1, partner_name: "North Park Foods LLP".into(), outlet_code: "BJ-02".into(), royalty_pct: 6.0, start_date: "2024-02-01".into(), end_date: "2027-01-25".into(), days_until_expiry: 26, status: "Expiring Soon".into() },
        FranchiseAgreement { id: 2, partner_name: "West Plaza Hospitality".into(), outlet_code: "BJ-03".into(), royalty_pct: 5.5, start_date: "2025-06-15".into(), end_date: "2028-06-14".into(), days_until_expiry: 532, status: "Active".into() },
    ]
}

pub fn franchise_leads() -> Vec<FranchiseLead> {
    vec![
        FranchiseLead { id: 1, applicant: "S. Banerjee".into(), city: "Eastport".into(), budget: "₹10L".into(), phone: "+91 98765 01091".into(), stage: "Qualified".into() },
        FranchiseLead { id: 2, applicant: "R. Vance".into(), city: "South Hill".into(), budget: "₹8L".into(), phone: "+91 98765 01099".into(), stage: "Discovery".into() },
    ]
}

pub fn royalty_runs() -> Vec<RoyaltyRun> {
    vec![
        RoyaltyRun { id: 1, period: "2026-12".into(), outlet_code: "BJ-02".into(), partner_name: "North Park Foods LLP".into(), gross_sales: 18400.0, royalty_pct: 6.0, royalty_due: 1104.0, settled: false },
        RoyaltyRun { id: 2, period: "2026-12".into(), outlet_code: "BJ-03".into(), partner_name: "West Plaza Hospitality".into(), gross_sales: 14200.0, royalty_pct: 5.5, royalty_due: 781.0, settled: true },
    ]
}

pub fn employees() -> Vec<EmployeeRecord> {
    vec![
        EmployeeRecord { id: 1, emp_code: "EMP-101".into(), outlet_id: "out-main".into(), name: "Alex Morgan".into(), email: "owner@bhojantra.local".into(), role: Role::Founder, pin: "741852".into(), shift_name: "All-Day".into(), monthly_salary: 0.0, overtime_hourly: 0.0, annual_leave_cap: 24, leaves_used: 2, active: true, face_consent: true, biometric_revoked: false, onboarding_status: "Approved".into() },
        EmployeeRecord { id: 2, emp_code: "EMP-102".into(), outlet_id: "out-main".into(), name: "Samira Shah".into(), email: "samira@bhojantra.local".into(), role: Role::Manager, pin: "583920".into(), shift_name: "Morning".into(), monthly_salary: 2800.0, overtime_hourly: 18.0, annual_leave_cap: 18, leaves_used: 4, active: true, face_consent: true, biometric_revoked: false, onboarding_status: "Approved".into() },
        EmployeeRecord { id: 3, emp_code: "EMP-103".into(), outlet_id: "out-main".into(), name: "Marcus Bell".into(), email: "marcus@bhojantra.local".into(), role: Role::Chef, pin: "294017".into(), shift_name: "Evening".into(), monthly_salary: 2400.0, overtime_hourly: 15.0, annual_leave_cap: 18, leaves_used: 3, active: true, face_consent: false, biometric_revoked: false, onboarding_status: "Approved".into() },
        EmployeeRecord { id: 4, emp_code: "EMP-104".into(), outlet_id: "out-main".into(), name: "Sora Tanaka".into(), email: "sora@bhojantra.local".into(), role: Role::Biller, pin: "639148".into(), shift_name: "Morning".into(), monthly_salary: 1950.0, overtime_hourly: 12.0, annual_leave_cap: 16, leaves_used: 1, active: true, face_consent: true, biometric_revoked: false, onboarding_status: "Approved".into() },
        EmployeeRecord { id: 5, emp_code: "EMP-201".into(), outlet_id: "out-north".into(), name: "Kiran Das".into(), email: "kiran@bhojantra.local".into(), role: Role::Manager, pin: "814726".into(), shift_name: "Morning".into(), monthly_salary: 2600.0, overtime_hourly: 16.0, annual_leave_cap: 18, leaves_used: 2, active: true, face_consent: true, biometric_revoked: false, onboarding_status: "Pending".into() },
    ]
}

pub fn shift_rules() -> Vec<ShiftRule> {
    vec![
        ShiftRule { id: 1, name: "Morning".into(), start_hhmm: "08:00".into(), end_hhmm: "16:00".into(), grace_minutes: 15, half_day_hours: 4.0 },
        ShiftRule { id: 2, name: "Evening".into(), start_hhmm: "15:30".into(), end_hhmm: "23:30".into(), grace_minutes: 15, half_day_hours: 4.0 },
        ShiftRule { id: 3, name: "Night Kiosk".into(), start_hhmm: "18:00".into(), end_hhmm: "02:00".into(), grace_minutes: 10, half_day_hours: 4.0 },
    ]
}

pub fn attendance_logs() -> Vec<AttendanceRecord> {
    vec![
        AttendanceRecord { id: 1, outlet_id: "out-main".into(), emp_code: "EMP-102".into(), employee_name: "Samira Shah".into(), date: "2026-12-30".into(), check_in: "07:56".into(), check_out: None, method: "Outlet QR".into(), distance_m: 18.4, geofence_ok: true, late: false, correction_note: None },
        AttendanceRecord { id: 2, outlet_id: "out-main".into(), emp_code: "EMP-104".into(), employee_name: "Sora Tanaka".into(), date: "2026-12-30".into(), check_in: "08:22".into(), check_out: None, method: "Personal QR".into(), distance_m: 31.0, geofence_ok: true, late: true, correction_note: None },
    ]
}

pub fn staff_warnings() -> Vec<StaffWarning> {
    vec![
        StaffWarning { id: 1, outlet_id: "out-main".into(), employee_name: "Sora Tanaka".into(), severity: "Notice".into(), reason: "Late check-in (2nd this month)".into(), issued_by: "Samira Shah".into(), date: "2026-12-28".into() },
    ]
}

pub fn payroll_runs() -> Vec<PayrollRun> {
    vec![PayrollRun {
        id: 1,
        outlet_id: "out-main".into(),
        period: "2026-12".into(),
        total_net: 7215.0,
        status: ApprovalStatus::Pending,
        locked: false,
        lines: vec![
            PayslipLine { emp_code: "EMP-102".into(), employee_name: "Samira Shah".into(), days_present: 26, base_pay: 2800.0, overtime_hours: 6.0, overtime_pay: 108.0, leave_deduction: 0.0, advance_deduction: 100.0, net_pay: 2808.0 },
            PayslipLine { emp_code: "EMP-103".into(), employee_name: "Marcus Bell".into(), days_present: 25, base_pay: 2400.0, overtime_hours: 4.0, overtime_pay: 60.0, leave_deduction: 0.0, advance_deduction: 0.0, net_pay: 2460.0 },
            PayslipLine { emp_code: "EMP-104".into(), employee_name: "Sora Tanaka".into(), days_present: 26, base_pay: 1950.0, overtime_hours: 3.0, overtime_pay: 36.0, leave_deduction: 39.0, advance_deduction: 0.0, net_pay: 1947.0 },
        ],
    }]
}

pub fn onboarding_drafts() -> Vec<OnboardingDraft> {
    vec![OnboardingDraft {
        id: 1,
        emp_code: "EMP-201".into(),
        full_name: "Kiran Das".into(),
        phone: "+1 555 219 0041".into(),
        id_type: "National ID".into(),
        id_last4: "4912".into(),
        bank_name: "Metro Bank".into(),
        bank_last4: "7821".into(),
        emergency_contact: "+1 555 219 0049".into(),
        face_consent: true,
        policy_accepted: true,
        status: ApprovalStatus::Pending,
    }]
}

pub fn trusted_devices() -> Vec<TrustedDevice> {
    vec![
        TrustedDevice { id: "dev-mac-01".into(), name: "Main Counter Mac".into(), platform: "macOS".into(), owner_name: "Alex Morgan".into(), outlet_id: "out-main".into(), last_seen: "Just now".into(), revoked: false },
        TrustedDevice { id: "dev-win-02".into(), name: "Backoffice PC".into(), platform: "Windows".into(), owner_name: "Samira Shah".into(), outlet_id: "out-main".into(), last_seen: "12 min ago".into(), revoked: false },
        TrustedDevice { id: "dev-and-03".into(), name: "Patio Handheld".into(), platform: "Android".into(), owner_name: "Sora Tanaka".into(), outlet_id: "out-main".into(), last_seen: "4 min ago".into(), revoked: false },
    ]
}

pub fn task_templates() -> Vec<TaskTemplate> {
    vec![
        TaskTemplate { id: 1, title: "Calibrate espresso grinder & pull test shot".into(), category: "Opening".into(), assigned_role: "Chef (KDS)".into(), due_hhmm: "08:15".into() },
        TaskTemplate { id: 2, title: "Verify opening cash float & receipt roll".into(), category: "Cash".into(), assigned_role: "Biller".into(), due_hhmm: "08:20".into() },
        TaskTemplate { id: 3, title: "Log chiller & milk temp (< 4C)".into(), category: "Food Safety".into(), assigned_role: "Manager".into(), due_hhmm: "12:00".into() },
    ]
}

pub fn tasks() -> Vec<StaffTask> {
    vec![
        StaffTask { id: 1, outlet_id: "out-main".into(), title: "Sanitize espresso bar & steam wands".into(), due: "16:30".into(), category: "Hygiene".into(), assigned_role: "Chef (KDS)".into(), completed: true },
        StaffTask { id: 2, outlet_id: "out-main".into(), title: "Verify walk-in chiller temperature (< 4C)".into(), due: "18:00".into(), category: "Food Safety".into(), assigned_role: "Manager".into(), completed: false },
        StaffTask { id: 3, outlet_id: "out-main".into(), title: "Reconcile shift drawer & close batch".into(), due: "23:00".into(), category: "Cash".into(), assigned_role: "Biller".into(), completed: false },
    ]
}

pub fn leaves() -> Vec<LeaveRequest> {
    vec![
        LeaveRequest { id: 1, outlet_id: "out-main".into(), employee_name: "Marcus Bell".into(), from_date: "2027-01-04".into(), to_date: "2027-01-05".into(), days: 2, leave_type: "Personal".into(), reason: "Family event".into(), status: ApprovalStatus::Pending },
    ]
}

pub fn approvals() -> Vec<ApprovalItem> {
    vec![
        ApprovalItem { id: 1, outlet_id: "out-main".into(), kind: ApprovalKind::CashExpense, reference: "CASH-3".into(), requested_by: "Samira Shah".into(), summary: "Packaging restock ₹285.00".into(), status: ApprovalStatus::Pending, decided_by: None, time: "14:25".into() },
        ApprovalItem { id: 2, outlet_id: "out-main".into(), kind: ApprovalKind::LeaveRequest, reference: "LV-1".into(), requested_by: "Marcus Bell".into(), summary: "2 days Personal (Jan 4–5)".into(), status: ApprovalStatus::Pending, decided_by: None, time: "13:10".into() },
        ApprovalItem { id: 3, outlet_id: "out-north".into(), kind: ApprovalKind::Onboarding, reference: "ONB-1".into(), requested_by: "Kiran Das".into(), summary: "Manager KYC & bank onboarding".into(), status: ApprovalStatus::Pending, decided_by: None, time: "11:45".into() },
    ]
}

pub fn audit_logs() -> Vec<AuditLogEntry> {
    vec![
        AuditLogEntry { id: 1, outlet_id: "out-main".into(), actor: "Alex Morgan".into(), role: "FOUNDER".into(), action: "DAY_OPEN".into(), target: "REG-01".into(), detail: "Opened register with ₹250.00 float".into(), time: "08:05".into() },
        AuditLogEntry { id: 2, outlet_id: "out-main".into(), actor: "Sora Tanaka".into(), role: "BILLER".into(), action: "SEAT_PIN_ISSUE".into(), target: "T-01 Patio".into(), detail: "Issued 6-digit table PIN (4h TTL)".into(), time: "16:12".into() },
    ]
}

pub fn qr_events() -> Vec<QrSecurityEvent> {
    vec![
        QrSecurityEvent { id: 1, outlet_id: "out-main".into(), target: "T-02 Window".into(), event: "1 invalid PIN attempt".into(), actor: "Guest".into(), time: "16:40".into() },
    ]
}

pub fn stock_alerts() -> Vec<StockAlert> {
    vec![
        StockAlert { id: 1, outlet_id: "out-main".into(), ingredient: "Arabica Espresso Beans".into(), current_qty: "2.4 kg".into(), alert_qty: "4.0 kg".into(), status: "Low Stock" },
        StockAlert { id: 2, outlet_id: "out-main".into(), ingredient: "Whole Barista Milk".into(), current_qty: "9.0 L".into(), alert_qty: "12.0 L".into(), status: "Expiring Soon" },
        StockAlert { id: 3, outlet_id: "out-west".into(), ingredient: "Oat Milk Tetra".into(), current_qty: "3.0 L".into(), alert_qty: "8.0 L".into(), status: "Low Stock" },
    ]
}

pub fn comms() -> CommsConfig {
    CommsConfig {
        email_provider: "Brevo".into(),
        email_from: brand::DEFAULT_NOREPLY_EMAIL.into(),
        email_enabled: true,
        sms_provider: "Twilio".into(),
        sms_enabled: true,
        whatsapp_enabled: true,
        whatsapp_sender: "+91 98765 43210".into(),
        openwa_url: "http://127.0.0.1:2785".into(),
        openwa_session_id: "pos-whatsapp".into(),
        openwa_mode: "dry_run".into(),
        openwa_accounts: vec![WhatsAppAccount {
            id: "pos-whatsapp".into(),
            session_name: "pos-whatsapp".into(),
            display_label: "Campus wali coffee Main".into(),
            phone_number: "+91 98765 43210".into(),
            outlet_id: "out-main".into(),
            status: "pending_pair".into(),
            pairing_code: None,
            is_default: true,
        }],
        draft_wa_label: String::new(),
        draft_wa_session: String::new(),
        draft_wa_phone: String::new(),
        hrms_enabled: false,
        hrms_url: "http://127.0.0.1:8001".into(),
        hrms_company: "BHOJANTRA".into(),
        erpnext_enabled: false,
        erpnext_url: "http://127.0.0.1:8002".into(),
        erpnext_company: "BHOJANTRA".into(),
        erpnext_cost_center: "Main - BJ".into(),
        razorpay_enabled: true,
        razorpay_key_id: "rzp_test_demo_key".into(),
        razorpay_webhook_configured: true,
        sheets_sync_enabled: true,
        sheets_target_name: "BHOJANTRA_Daily_Sales_2026".into(),
        sheets_last_sync: "2026-12-30 16:45".into(),
        firebase_auth_enabled: true,
    }
}

pub fn message_templates() -> Vec<MessageTemplate> {
    vec![
        MessageTemplate { id: 1, key: "receipt_email".into(), channel: "Email".into(), subject: "Your receipt from {{outlet}}".into(), body: "Thank you for visiting! Total: {{total}} | Bill: {{tracking}}".into() },
        MessageTemplate { id: 2, key: "table_otp".into(), channel: "Email".into(), subject: "Table verification OTP".into(), body: "Your 6-digit table verification code is {{otp}}.".into() },
        MessageTemplate { id: 3, key: "order_ready_msg".into(), channel: "Messaging".into(), subject: "Order Ready".into(), body: "Hi {{guest}}, order {{tracking}} is ready for pickup!".into() },
    ]
}

pub fn outbox() -> Vec<OutboxMessage> {
    vec![
        OutboxMessage { id: 1, channel: "Email (Brevo)".into(), recipient: "elena@example.com".into(), subject: "Receipt ORD-1041".into(), status: "Queued".into(), time: "17:10".into() },
        OutboxMessage { id: 2, channel: brand::MESSAGING_GATEWAY_LABEL.into(), recipient: "+1 555 612 8820".into(), subject: "Order Ready ORD-1043".into(), status: "Sent".into(), time: "17:02".into() },
    ]
}

pub fn languages() -> Vec<LanguagePack> {
    vec![
        LanguagePack { code: "en".into(), name: "English".into(), rtl: false, entries: vec![("pos.pay".into(), "Charge Order".into()), ("pos.kot".into(), "Send KOT".into()), ("nav.cash".into(), "Cash Counter".into())] },
        LanguagePack { code: "hi".into(), name: "Hindi".into(), rtl: false, entries: vec![("pos.pay".into(), "भुगतान करें".into()), ("pos.kot".into(), "KOT भेजें".into()), ("nav.cash".into(), "कैश काउंटर".into())] },
        LanguagePack { code: "ar".into(), name: "Arabic (RTL)".into(), rtl: true, entries: vec![("pos.pay".into(), "الدفع".into()), ("pos.kot".into(), "إرسال الطلب".into()), ("nav.cash".into(), "الصندوق".into())] },
    ]
}

pub fn notifications() -> Vec<NotificationItem> {
    vec![
        NotificationItem { id: 1, outlet_id: "out-main".into(), title: "Low Stock Alert".into(), body: "Arabica Espresso Beans at 2.4 kg (threshold 4.0 kg)".into(), unread: true, time: "16:40".into() },
        NotificationItem { id: 2, outlet_id: "out-north".into(), title: "Agreement Expiring Soon".into(), body: "North Park Foods LLP expires in 26 days".into(), unread: true, time: "14:00".into() },
        NotificationItem { id: 3, outlet_id: "out-main".into(), title: "Pending Approval".into(), body: "3 operational requests awaiting review".into(), unread: false, time: "13:15".into() },
    ]
}

pub fn backups() -> Vec<BackupRecord> {
    vec![
        BackupRecord { name: "snapshot-2026-12-30-1600.json".into(), kind: "Edge Snapshot".into(), size: "42 KB".into(), created_at: "2026-12-30 16:00".into() },
        BackupRecord { name: "backup-2026-12-29-2300.sql.zip".into(), kind: "MariaDB Dump".into(), size: "18.4 MB".into(), created_at: "2026-12-29 23:00".into() },
    ]
}

pub fn role_policies() -> Vec<RolePolicy> {
    Role::ALL
        .into_iter()
        .map(|role| RolePolicy {
            role,
            permissions: role.permissions().iter().map(|s| (*s).to_owned()).collect(),
        })
        .collect()
}
