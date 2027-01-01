//! Medição dos quadros da janela sobre um cofre de verdade (sem janela, sem GPU).
//!
//! Não roda no `cargo test` comum: precisa de uma **cópia** de um cofre em
//! `SBF_MEDIR_COFRE` (e de `XDG_DATA_HOME` apontando para uma pasta de dados de ensaio).
//! Nada aqui escreve no cofre, exceto a tabela `medicao_escrita`, que o teste cria para
//! imitar o worker gravando por fora (por isso o cofre tem de ser uma cópia).
//!
//! ```text
//! SBF_MEDIR_COFRE=<copia> XDG_DATA_HOME=<dados> cargo test --release -p sbf \
//!     medicao::medir_os_quadros -- --ignored --nocapture
//! ```

use std::time::{Duration, Instant};

use egui::{Event, Pos2, pos2, vec2};

/// CPU da thread que chama (nanossegundos), de `/proc/thread-self/schedstat`.
fn cpu_da_thread_ns() -> u64 {
    std::fs::read_to_string("/proc/thread-self/schedstat")
        .ok()
        .and_then(|t| t.split_whitespace().next().and_then(|n| n.parse().ok()))
        .unwrap_or(0)
}

/// Bytes lidos pelo processo inteiro (`rchar`), de `/proc/self/io`.
fn rchar() -> u64 {
    std::fs::read_to_string("/proc/self/io")
        .ok()
        .and_then(|t| {
            t.lines().find_map(|l| {
                l.strip_prefix("rchar: ")
                    .and_then(|n| n.trim().parse().ok())
            })
        })
        .unwrap_or(0)
}

#[derive(Debug, Clone, Default)]
struct Amostra {
    faltas: std::collections::BTreeMap<&'static str, u64>,
    relogio: Duration,
    cpu_ms: f64,
    lido_kb: f64,
}

struct Palco {
    ctx: egui::Context,
    app: crate::App,
    tempo: f64,
}

impl Palco {
    fn quadro(&mut self, eventos: Vec<Event>) -> Amostra {
        self.tempo += 0.016;
        let entrada = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1480.0, 920.0))),
            events: eventos,
            time: Some(self.tempo),
            ..Default::default()
        };
        let app = &mut self.app;
        if std::env::var_os("SBF_MEDIR_MARCAR").is_some() {
            eprintln!("<<quadro {:.3}", self.tempo);
        }
        let antes = app.casca.app.janela().faltas_do_cache();
        let (cpu0, lido0, t0) = (cpu_da_thread_ns(), rchar(), Instant::now());
        let mut saida = self.ctx.run_ui(entrada, |ui| app.desenhar(ui));
        let relogio = t0.elapsed();
        if std::env::var_os("SBF_MEDIR_MARCAR").is_some() {
            eprintln!(
                ">>quadro {:.3} {:.2} ms",
                self.tempo,
                relogio.as_secs_f64() * 1e3
            );
        }
        saida.textures_delta.clear();
        let depois = app.casca.app.janela().faltas_do_cache();
        let faltas = depois
            .into_iter()
            .filter_map(|(k, v)| {
                let d = v - antes.get(k).copied().unwrap_or(0);
                (d > 0).then_some((k, d))
            })
            .collect();
        Amostra {
            faltas,
            relogio,
            cpu_ms: (cpu_da_thread_ns() - cpu0) as f64 / 1e6,
            lido_kb: (rchar() - lido0) as f64 / 1024.0,
        }
    }

    fn assentar(&mut self) {
        for _ in 0..8 {
            self.quadro(Vec::new());
        }
    }
}

fn resumo(rotulo: &str, situacao: &str, a: &[Amostra]) {
    if a.is_empty() {
        return;
    }
    let mut ms: Vec<f64> = a.iter().map(|x| x.relogio.as_secs_f64() * 1e3).collect();
    ms.sort_by(|x, y| x.total_cmp(y));
    let mediana = ms[ms.len() / 2];
    let maximo = ms[ms.len() - 1];
    let cpu: f64 = a.iter().map(|x| x.cpu_ms).sum::<f64>() / a.len() as f64;
    let lido: f64 = a.iter().map(|x| x.lido_kb).sum::<f64>() / a.len() as f64;
    let lido_max = a.iter().map(|x| x.lido_kb).fold(0.0, f64::max);
    println!(
        "| {rotulo:<14} | {situacao:<22} | {:>3} | {mediana:>8.2} | {maximo:>8.2} | {cpu:>8.2} | {lido:>9.1} | {lido_max:>9.1} |",
        a.len()
    );
}

/// As rotas a medir: os quatro lugares, as abas do Dinheiro e algumas áreas do inventário.
fn rotas() -> Vec<(&'static str, String)> {
    use sbf_inventario::consulta::Area;
    use sbf_janela::Destino;
    let area = |a: Area| Destino::Area(a).rota();
    vec![
        ("ciclo", sbf_janela::lugares::ROTA_DO_CICLO.to_owned()),
        ("sem-dono", sbf_janela::sem_dono_ui::ROTA.to_owned()),
        ("contas", area(Area::ContasECartoes)),
        ("movimentacoes", area(Area::Movimentacoes)),
        ("dividas", area(Area::Dividas)),
        ("oficina", sbf_janela::lugares::ROTA_DA_OFICINA.to_owned()),
        ("documentos", area(Area::Documentos)),
        ("a-triar", area(Area::ATriar)),
        ("visao-geral", area(Area::VisaoGeral)),
    ]
}

/// Grava no cofre por outra conexão, como o worker: uma tabela à parte, sem checkpoint, com
/// `kb` de WAL novo.
fn escrever_por_fora(cofre: &std::path::Path, kb: usize, rodada: u32) {
    let c = rusqlite::Connection::open(cofre.join("inventario.sqlite")).expect("abrir");
    c.busy_timeout(Duration::from_secs(30)).expect("espera");
    // Começa de um WAL vazio e não deixa o SQLite fechar o novo: ~4 MB, como o do worker.
    let _ = c.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()));
    c.pragma_update(None, "wal_autocheckpoint", 0).expect("wal");
    c.execute(
        "CREATE TABLE IF NOT EXISTS medicao_escrita (id INTEGER PRIMARY KEY, lixo BLOB)",
        [],
    )
    .expect("tabela");
    let bloco = vec![7_u8; 1024];
    let tx = c.unchecked_transaction().expect("transação");
    for i in 0..kb {
        tx.execute(
            "INSERT INTO medicao_escrita (lixo) VALUES (?1)",
            rusqlite::params![&bloco],
        )
        .expect("linha");
        let _ = (i, rodada);
    }
    tx.commit().expect("commit");
}

#[test]
#[ignore = "mede com um cofre de verdade: SBF_MEDIR_COFRE=<copia do cofre>"]
fn medir_os_quadros() {
    let Some(cofre) = std::env::var_os("SBF_MEDIR_COFRE").map(std::path::PathBuf::from) else {
        panic!("defina SBF_MEDIR_COFRE com a pasta de uma CÓPIA do cofre");
    };
    let inventario = crate::inventario::abrir(&cofre).expect("abrir o cofre");
    let mut inventario = inventario;
    let mut app = inventario.janela.take().expect("a janela completa");
    match std::env::var("SBF_MEDIR_MODO").as_deref() {
        Ok("classico") => app.casca.estado.modo_foco = false,
        Ok("enxuto") => app.casca.estado.modo_foco = true,
        _ => {}
    }
    println!("modo enxuto: {}", app.casca.estado.modo_foco);
    let ctx = egui::Context::default();
    sbf_janela::tema::instalar_fontes(&ctx);
    sbf_janela::tema::aplicar(&ctx, sbf_janela::tema::TEMA_PADRAO);
    let mut palco = Palco {
        ctx,
        app,
        tempo: 0.0,
    };
    println!(
        "| {:<14} | {:<22} | {:>3} | {:>8} | {:>8} | {:>8} | {:>9} | {:>9} |",
        "rota", "situação", "n", "med ms", "max ms", "cpu ms", "lido KB", "lido max"
    );
    println!(
        "|{:-<16}|{:-<24}|{:-<5}|{:-<10}|{:-<10}|{:-<10}|{:-<11}|{:-<11}|",
        "", "", "", "", "", "", "", ""
    );
    let primeiro = palco.quadro(Vec::new());
    resumo("(abertura)", "primeiro quadro", &[primeiro]);
    palco.assentar();
    let so = std::env::var("SBF_MEDIR_ROTAS").unwrap_or_default();
    for (nome, rota) in rotas() {
        if !so.is_empty() && !so.split(',').any(|r| r == nome) {
            continue;
        }
        let t = Instant::now();
        bancada_casca::abrir(&palco.ctx, rota.clone());
        let entrada = palco.quadro(Vec::new());
        resumo(nome, "entrada na rota", &[entrada]);
        let _ = t;
        palco.assentar();
        // Parado: o app não repinta sozinho; cada quadro é um repinte do relógio (3 s).
        let parado: Vec<Amostra> = (0..15).map(|_| palco.quadro(Vec::new())).collect();
        resumo(nome, "parado", &parado);
        // Parado de verdade: um quadro a cada 2,1 s (o relógio real), sem escrita nenhuma. É o
        // que mostra o que a janela relê sozinha, como a Caixa de entrada.
        let tiques: Vec<Amostra> = (0..3)
            .map(|_| {
                std::thread::sleep(Duration::from_millis(2100));
                palco.quadro(Vec::new())
            })
            .collect();
        resumo(nome, "parado, 1 quadro a cada 2,1 s", &tiques);
        // Ponteiro em movimento.
        let mouse: Vec<Amostra> = (0..30)
            .map(|i| {
                let p = pos2(
                    300.0 + 20.0 * (i % 40) as f32,
                    300.0 + 7.0 * (i % 30) as f32,
                );
                palco.quadro(vec![Event::PointerMoved(p)])
            })
            .collect();
        resumo(nome, "mouse mexendo", &mouse);
        // Escrita externa de ~4 MB de WAL: os quadros dos próximos segundos.
        escrever_por_fora(&cofre, 4096, 0);
        let mut depois = Vec::new();
        let limite = Instant::now() + Duration::from_millis(5000);
        while Instant::now() < limite {
            depois.push(palco.quadro(Vec::new()));
            std::thread::sleep(Duration::from_millis(100));
        }
        let pior = depois
            .iter()
            .max_by(|a, b| a.relogio.cmp(&b.relogio))
            .cloned()
            .unwrap_or_default();
        resumo(nome, "escrita fora (pior)", std::slice::from_ref(&pior));
        println!(
            "|                |   ↳ idas à Consulta no pior quadro: {:?}",
            pior.faltas
        );
        let mut todas: std::collections::BTreeMap<&str, u64> = Default::default();
        for a in &depois {
            for (k, v) in &a.faltas {
                *todas.entry(k).or_default() += v;
            }
        }
        println!("|                |   ↳ idas à Consulta em 5 s: {todas:?}");
        let soma_cpu: f64 = depois.iter().map(|x| x.cpu_ms).sum();
        let soma_lido: f64 = depois.iter().map(|x| x.lido_kb).sum();
        println!(
            "|                |   ↳ 5 s após a escrita: {} quadros, {soma_cpu:.1} ms de CPU, {soma_lido:.0} KB lidos",
            depois.len()
        );
    }
}

/// Cronometra cada leitura da `Consulta` com o cache do SQLite quente e logo depois de uma
/// escrita por fora (que o esfria). É o que o quadro faz na thread da janela.
#[test]
#[ignore = "mede com um cofre de verdade: SBF_MEDIR_COFRE=<copia do cofre>"]
fn medir_as_consultas_depois_da_escrita() {
    use sbf_inventario::Consulta;
    use sbf_inventario::consulta::{Area, Filtro, PedidoDeTabela};
    let Some(cofre) = std::env::var_os("SBF_MEDIR_COFRE").map(std::path::PathBuf::from) else {
        panic!("defina SBF_MEDIR_COFRE com a pasta de uma CÓPIA do cofre");
    };
    let leitor = sbf_inventario::leitor::LeitorSqlite::abrir(&cofre.join("inventario.sqlite"))
        .expect("leitor");
    let areas = [
        Area::ATriar,
        Area::Documentos,
        Area::Registros,
        Area::Movimentacoes,
        Area::ContasECartoes,
        Area::Dividas,
    ];
    let cronometrar = |nome: &str, f: &dyn Fn()| {
        let (cpu0, lido0, t0) = (cpu_da_thread_ns(), rchar(), Instant::now());
        f();
        println!(
            "{nome:<34} {:>8.2} ms  cpu {:>8.2} ms  lido {:>9.1} KB",
            t0.elapsed().as_secs_f64() * 1e3,
            (cpu_da_thread_ns() - cpu0) as f64 / 1e6,
            (rchar() - lido0) as f64 / 1024.0
        );
    };
    let tudo = |leitor: &sbf_inventario::leitor::LeitorSqlite| {
        let _ = leitor.contagens();
        for a in areas {
            let _ = leitor.tabela_paginada(
                &PedidoDeTabela::Area {
                    area: a,
                    filtro: Filtro::default(),
                },
                0,
                1000,
            );
            let _ = leitor.painel_da_area(a, &Filtro::default());
        }
    };
    for rodada in ["quente 1", "quente 2"] {
        cronometrar(&format!("tudo ({rodada})"), &|| tudo(&leitor));
    }
    cronometrar("contagens (quente)", &|| {
        let _ = leitor.contagens();
    });
    escrever_por_fora(&cofre, 4096, 0);
    cronometrar("contagens (1ª após escrita)", &|| {
        let _ = leitor.contagens();
    });
    cronometrar("contagens (2ª)", &|| {
        let _ = leitor.contagens();
    });
    escrever_por_fora(&cofre, 4096, 1);
    for a in areas {
        cronometrar(&format!("tabela_paginada {a:?} (após escrita)"), &|| {
            let _ = leitor.tabela_paginada(
                &PedidoDeTabela::Area {
                    area: a,
                    filtro: Filtro::default(),
                },
                0,
                1000,
            );
        });
        cronometrar(&format!("painel_da_area {a:?} (1ª)"), &|| {
            let _ = leitor.painel_da_area(a, &Filtro::default());
        });
    }
}
