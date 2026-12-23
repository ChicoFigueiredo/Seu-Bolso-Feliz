//! De ponta a ponta (spec 19): o worker roda os vigias num cofre temporário, com dados
//! fictícios, e a janela abre o mesmo cofre.

use std::sync::atomic::AtomicBool;

use bancada_casca::Casca;
use egui::{Event, PointerButton, Pos2, pos2, vec2};
use rusqlite::Connection;
use sbf_inventario::caixa_de_entrada::{self as caixa, Canal, Chegada, Estado, Leitura};
use sbf_janela::lugares;
use sbf_janela::{AppSbf, EstadoDaBarra, Janela};
use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, EstadoDoVigia, Fonte,
    Frequencia, LuzDaProva, Natureza, NovoRecorrente, Planejamento, PlanejamentoSqlite, Prazo,
    Procura, Quem, Versao, Vigia,
};
use sbf_worker::config::Config;
use sbf_worker::laco::{Dados, Worker};

/// Um compromisso vigiado no banco, o débito dele no extrato e um documento que ninguém
/// reivindica.
fn cofre_ficticio(hoje: Data) -> tempfile::TempDir {
    let pasta = tempfile::tempdir().expect("cofre");
    let caminho = pasta.path().join("inventario.sqlite");
    let mut inventario = sbf_inventario::banco::Inventario::abrir(&caminho).expect("inventário");
    inventario
        .migrar(pasta.path().join("copia.sqlite"))
        .expect("migrar");
    let c = Connection::open(&caminho).expect("abrir");
    caixa::registrar(
        &c,
        &Leitura {
            content_hash: "b".repeat(64),
            nome: "boleto-sem-dono.pdf".into(),
            tipo: None,
            resumo: None,
            estado: Estado::NaoReconhecido,
        },
        &Chegada {
            canal: Canal::Telegram,
            reabrir: false,
        },
    )
    .expect("caixa");
    c.execute(
        "INSERT OR IGNORE INTO fonte (id, tipo, descricao) VALUES ('pluggy', 'conexao', 'ficticia')",
        [],
    )
    .expect("fonte");
    c.execute(
        "INSERT INTO registro (external_ref, fonte_id, tipo, data, data_tipo, valor_centavos,
             descricao_original, supplier_name_raw, conta_provavel, extraido_por)
         VALUES ('pluggy:txn_ficticia', 'pluggy', 'debito', ?1, 'pagamento', -5000,
             'PIX EMPRESA EXEMPLO', 'EMPRESA EXEMPLO', 'BANCO FICTICIO · 0001', 'teste')",
        [hoje.to_string()],
    )
    .expect("extrato");

    let mut s = PlanejamentoSqlite::novo(
        Banco::abrir(pasta.path().join("planejamento.sqlite")).expect("banco"),
        Box::new(sbf_planejamento::SemSaldos),
    );
    let competencia = Competencia::de_data(hoje);
    let recorrente = s
        .aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: "Compromisso Exemplo".into(),
                    grupo: "Geral".into(),
                    subgrupo: None,
                    posicao: 1,
                    natureza: Natureza::Saida,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: competencia,
                        valor: Some(Centavos(5_000)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal {
                            dia: hoje.dia.min(28),
                        },
                        conta: None,
                        centro: None,
                        fornecedor: None,
                        categoria: None,
                        nota: None,
                    },
                },
                origem: None,
            },
            Autor::Usuario,
        )
        .expect("criar")
        .alvo;
    s.aplicar(
        Alteracao::DefinirVigias {
            recorrente,
            desde: competencia,
            vigias: Some(vec![Vigia {
                id: "v1".into(),
                estado: EstadoDoVigia::Ativo,
                procura: Procura::Banco {
                    conta: None,
                    quem: Quem {
                        texto: Some("empresa exemplo".into()),
                        ..Quem::default()
                    },
                },
                faixa: None,
            }]),
        },
        Autor::Usuario,
    )
    .expect("vigiar");
    pasta
}

struct Tela {
    ctx: egui::Context,
    casca: Casca<AppSbf>,
    nos: Vec<(String, Pos2)>,
}

impl Tela {
    fn quadro(&mut self, eventos: Vec<Event>) {
        let entrada = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, vec2(1440.0, 1600.0))),
            events: eventos,
            ..Default::default()
        };
        let casca = &mut self.casca;
        let mut saida = self.ctx.run_ui(entrada, |ui| lugares::quadro(casca, ui));
        saida.textures_delta.clear();
        if let Some(arvore) = saida.platform_output.accesskit_update {
            self.nos = arvore
                .nodes
                .iter()
                .filter_map(|(_, n)| {
                    let rotulo = n.label().or_else(|| n.value())?;
                    let r = n.bounds()?;
                    let centro = pos2(((r.x0 + r.x1) / 2.0) as f32, ((r.y0 + r.y1) / 2.0) as f32);
                    Some((rotulo.to_owned(), centro))
                })
                .collect();
        }
    }

    fn assentar(&mut self) {
        for _ in 0..6 {
            self.quadro(Vec::new());
        }
    }

    fn achar(&self, trecho: &str) -> Pos2 {
        self.nos
            .iter()
            .find(|(r, _)| r.contains(trecho))
            .map(|(_, p)| *p)
            .unwrap_or_else(|| panic!("sem {trecho:?} em {:?}", self.nos))
    }

    fn clicar(&mut self, em: Pos2) {
        self.quadro(vec![Event::PointerMoved(em)]);
        for pressed in [true, false] {
            self.quadro(vec![Event::PointerButton {
                pos: em,
                button: PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            }]);
        }
        self.assentar();
    }

    fn luz_do_banco(&self, hoje: Data) -> LuzDaProva {
        let janela = self.casca.app.janela();
        let periodo = sbf_janela::controle::Navegador::novo(hoje).periodo();
        let luzes = janela
            .planejamento
            .as_ref()
            .expect("planejamento")
            .0
            .luzes(&periodo, hoje)
            .expect("luzes");
        assert_eq!(luzes.len(), 1);
        luzes[0].1.banco
    }
}

#[test]
fn o_worker_acha_e_a_janela_mostra_e_desfaz() {
    let hoje = Data::hoje_em_sao_paulo();
    let cofre = cofre_ficticio(hoje);
    let dados = cofre.path().join("dados-de-teste");

    let mut worker = Worker::novo(
        Dados::novos(cofre.path(), &dados),
        Config::default(),
        None,
        None,
    )
    .expect("worker")
    .com_vigias(Box::new(crate::vigias::VigiasReais {
        cofre: cofre.path().to_owned(),
    }));
    worker.coletar_tudo(sbf_worker::estado::agora(), &AtomicBool::new(false));
    drop(worker);

    let ctx = egui::Context::default();
    ctx.enable_accesskit();
    sbf_janela::tema::instalar_fontes(&ctx);
    let mut janela = Janela::nova();
    janela.ligar_planejamento(Box::new(
        crate::vigias::abrir(&cofre.path().join("planejamento.sqlite"), cofre.path())
            .expect("planejamento"),
    ));
    janela.ligar_ronda(Box::new(sbf_janela::ronda::RondaDoWorker { pasta: dados }));
    janela.controle.navegador = sbf_janela::controle::Navegador::novo(hoje);
    let caminho = cofre.path().join("inventario.sqlite");
    let consulta = sbf_inventario::leitor::LeitorSqlite::abrir(&caminho).expect("leitor");
    let comandos = sbf_inventario::banco::Inventario::abrir(&caminho).expect("inventário");
    let app = AppSbf::novo(
        janela,
        Box::new(consulta),
        Box::new(comandos),
        EstadoDaBarra::default(),
    );
    let mut casca = Casca::nova(app, sbf_janela::config_da_casca()).expect("temas");
    lugares::arrumar(&mut casca);
    let mut tela = Tela {
        ctx,
        casca,
        nos: Vec::new(),
    };
    tela.assentar();

    // A frase da ronda, a luz achada e a pergunta Sem dono.
    tela.achar("os vigias acharam 1 pagamento: Compromisso Exemplo");
    assert_eq!(tela.luz_do_banco(hoje), LuzDaProva::Achou);
    assert_eq!(tela.casca.app.janela().sem_dono(), 1);
    let sem_dono = tela.achar("Sem dono, 1");
    tela.clicar(sem_dono);
    tela.achar("O que nenhum vigia reivindicou");
    let ciclo = tela.achar("Ciclo");
    tela.clicar(ciclo);

    // O Desfazer da Prova.
    {
        let mut janela = tela.casca.app.janela();
        let periodo = sbf_janela::controle::Navegador::novo(hoje).periodo();
        let id = janela
            .planejamento
            .as_ref()
            .expect("planejamento")
            .0
            .luzes(&periodo, hoje)
            .expect("luzes")[0]
            .0
            .clone();
        janela.controle.navegador = sbf_janela::controle::Navegador::novo(hoje);
        janela.controle.selecionada = Some(id);
        janela.controle.ciclo.prova_aberta = true;
    }
    tela.assentar();
    let desfazer = tela.achar("Não é este, desfazer");
    tela.clicar(desfazer);
    assert_ne!(tela.luz_do_banco(hoje), LuzDaProva::Achou);
}
