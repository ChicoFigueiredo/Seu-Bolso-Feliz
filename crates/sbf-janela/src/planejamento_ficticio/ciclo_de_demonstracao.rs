//! O ciclo da demonstração da tela **Ciclo** (spec 19): o dinheiro acaba antes do salário, há
//! um compromisso cego, provados e abertos. Pessoas, empresas e valores inventados.

use sbf_planejamento::{
    DocumentoAchado, EstadoDoVigia, Faixa, Procura, Quem, Vigia, VigiasDoCompromisso,
};

use super::*;

/// A conta corrente e o cartão fictícios.
const CONTA_CORRENTE: &str = "CC-0001";
const CONTA_DO_CARTAO: &str = "LUME-01";

/// O "hoje" do ciclo da demonstração.
pub const HOJE_DO_CICLO: &str = "2026-12-23";

/// (id, nome, grupo, valor em centavos, dia do mês, fornecedor, conta, paga hoje, espera documento,
/// documento deste mês, entrada)
struct Item {
    id: &'static str,
    nome: &'static str,
    grupo: &'static str,
    valor: i64,
    dia: u8,
    fornecedor: &'static str,
    conta: &'static str,
    provada: bool,
    espera_documento: bool,
    documento: bool,
    entrada: bool,
}

#[allow(clippy::too_many_arguments)]
const fn item(
    id: &'static str,
    nome: &'static str,
    grupo: &'static str,
    valor: i64,
    dia: u8,
    fornecedor: &'static str,
    conta: &'static str,
    estado: (bool, bool, bool),
) -> Item {
    Item {
        id,
        nome,
        grupo,
        valor,
        dia,
        fornecedor,
        conta,
        provada: estado.0,
        espera_documento: estado.1,
        documento: estado.2,
        entrada: false,
    }
}

const ACADEMIA: &str = "rec_academia";

/// As contas a mais do ciclo cheio, todas no dia 28 (com as quatro da demonstração, 25).
const NO_MESMO_DIA: [&str; 21] = [
    "Contador",
    "Escola de música",
    "Plano de saúde",
    "Dentista",
    "Jardineiro",
    "Piscineiro",
    "Veterinário",
    "Clube",
    "Curso de idiomas",
    "Transporte escolar",
    "Seguro da casa",
    "Alarme",
    "Lavanderia",
    "Estacionamento",
    "Pedágio",
    "Armazenamento",
    "Domínio do site",
    "Assinatura de café",
    "Manutenção do elevador",
    "Taxa de coleta",
    "Sindicato",
];
/// No ciclo cheio, o que passa a vencer antes de hoje: o salário fica sem prova.
const ANTES_DE_HOJE: [(&str, u8); 4] = [
    ("rec_mercado", 21),
    ("rec_agua", 22),
    ("rec_condominio", 22),
    ("rec_salario", 21),
];

const ITENS: &[Item] = {
    const C: &str = CONTA_CORRENTE;
    const L: &str = CONTA_DO_CARTAO;
    const PAGA: (bool, bool, bool) = (true, true, true);
    const PAGA_SEM_DOC: (bool, bool, bool) = (true, false, false);
    const CHEGOU: (bool, bool, bool) = (false, true, true);
    const ESPERA: (bool, bool, bool) = (false, true, false);
    const SO_BANCO: (bool, bool, bool) = (false, false, false);
    const E: &str = "Essencial";
    const LAR: &str = "Lar";
    const EMP: &str = "Empréstimos";
    const CS: &str = "Cartão e seguro";
    const A: &str = "Assinaturas";
    const IN: &str = "Entradas";
    &[
        item(
            "rec_diarista",
            "Diarista",
            E,
            64_000,
            20,
            "Rosa Prado",
            C,
            PAGA,
        ),
        item(
            "rec_energia",
            "Energia",
            E,
            31_820,
            28,
            "Luz do Planalto",
            C,
            CHEGOU,
        ),
        item(
            "rec_mercado",
            "Mercado do mês",
            E,
            90_000,
            31,
            "Mercado Ipê",
            C,
            SO_BANCO,
        ),
        item(
            "rec_agua",
            "Água",
            E,
            9_630,
            5,
            "Águas do Cerrado",
            C,
            ESPERA,
        ),
        item(
            "rec_condominio",
            "Condomínio",
            E,
            71_240,
            7,
            "Edifício Aroeira",
            C,
            ESPERA,
        ),
        item(
            "rec_celular",
            "Celular",
            LAR,
            12_990,
            28,
            "Onda Móvel",
            C,
            CHEGOU,
        ),
        item(
            "rec_internet",
            "Internet",
            LAR,
            14_990,
            28,
            "Fibra Sul",
            C,
            CHEGOU,
        ),
        item(
            "rec_guarda",
            "Guarda-móveis",
            LAR,
            39_600,
            28,
            "Guarda Bem",
            C,
            CHEGOU,
        ),
        item("rec_gas", "Gás", LAR, 6_200, 1, "Gás Modelo", C, SO_BANCO),
        item(
            "rec_casa",
            "Prestação da casa",
            EMP,
            214_000,
            1,
            "Banco Horizonte",
            C,
            ESPERA,
        ),
        item(
            "rec_financiamento",
            "Prestação do carro",
            EMP,
            98_000,
            10,
            "Banco Horizonte",
            C,
            ESPERA,
        ),
        item(
            "rec_seguro",
            "Seguro do carro",
            CS,
            18_890,
            23,
            "Seguros Farol",
            L,
            CHEGOU,
        ),
        item(
            "rec_fatura",
            "Fatura do cartão",
            CS,
            238_000,
            10,
            "Banco Lume",
            L,
            ESPERA,
        ),
        item(
            "rec_musica",
            "Música",
            A,
            2_390,
            21,
            "Toca Aí",
            C,
            PAGA_SEM_DOC,
        ),
        item(
            "rec_filmes",
            "Filmes",
            A,
            4_490,
            22,
            "Cine em Casa",
            C,
            PAGA_SEM_DOC,
        ),
        item(
            "rec_nuvem",
            "Nuvem",
            A,
            1_490,
            25,
            "Guarda Tudo",
            C,
            SO_BANCO,
        ),
        item(
            "rec_jornal",
            "Jornal",
            A,
            2_990,
            4,
            "Folha do Lago",
            C,
            SO_BANCO,
        ),
        item(
            "rec_academia",
            "Academia",
            A,
            11_900,
            4,
            "Academia Pulso",
            C,
            SO_BANCO,
        ),
        Item {
            entrada: true,
            ..item(
                "rec_aluguel",
                "Aluguel da vaga",
                IN,
                35_000,
                4,
                "Tiago Neri",
                C,
                SO_BANCO,
            )
        },
        Item {
            entrada: true,
            ..item(
                "rec_salario",
                "Salário",
                IN,
                840_000,
                15,
                "Editora Jatobá",
                C,
                ESPERA,
            )
        },
    ]
};

impl PlanejamentoFicticio {
    /// O ciclo da demonstração em torno de `hoje` (pensado para [`HOJE_DO_CICLO`]).
    pub fn do_ciclo(hoje: Data) -> Self {
        Self::montar_ciclo(hoje, false)
    }

    /// Para testes e capturas: um ciclo com mais de 40 contas, 25 delas num dia só, várias
    /// vencidas (mais do que o saldo cobre) e o salário sem prova.
    pub fn ciclo_cheio(hoje: Data) -> Self {
        Self::montar_ciclo(hoje, true)
    }

    fn montar_ciclo(hoje: Data, cheio: bool) -> Self {
        let h = Competencia::de_data(hoje);
        let inicio = h.somar_meses(-6);
        let mut s = Self::vazio(hoje);
        s.grupos = [
            "Essencial",
            "Lar",
            "Empréstimos",
            "Cartão e seguro",
            "Assinaturas",
            "Entradas",
        ]
        .iter()
        .enumerate()
        .map(|(i, n)| Grupo {
            nome: (*n).into(),
            posicao: i as i64 * 10,
        })
        .collect();
        for (i, it) in ITENS.iter().enumerate() {
            let mut v = versao(
                Some(Centavos(it.valor)),
                Certeza::Confirmado,
                Fonte::Contrato,
                Frequencia::Mensal { dia: it.dia },
                // A academia tem um ano de histórico: é o vigia que ainda espera ativação.
                if it.id == ACADEMIA {
                    h.somar_meses(-11)
                } else {
                    inicio
                },
                it.conta,
                "Casa",
            );
            v.fornecedor = Some(it.fornecedor.into());
            s.recorrentes.push(Recorrente {
                id: it.id.into(),
                nome: it.nome.into(),
                grupo: it.grupo.into(),
                subgrupo: None,
                posicao: (i as i64 + 1) * 10,
                natureza: if it.entrada {
                    Natureza::Entrada
                } else {
                    Natureza::Saida
                },
                prazo: Prazo::SemFim,
                versoes: vec![v],
                pausas: Vec::new(),
                cancelamento: None,
                arquivado: false,
                excluido: None,
                versao_do_registro: 1,
            });
        }
        if cheio {
            s.encher_o_ciclo(h);
        }
        s.saldos = vec![
            Saldo {
                conta: CONTA_CORRENTE.into(),
                valor: Centavos(590_000),
                quando: format!("{hoje}T10:00:00Z"),
            },
            // O cartão está há 8 dias sem coleta: seus compromissos ficam cegos.
            Saldo {
                conta: CONTA_DO_CARTAO.into(),
                valor: Centavos::ZERO,
                quando: format!("{}T10:00:00Z", hoje.somar_dias(-8)),
            },
        ];
        s.semear_ciclo_pago(hoje);
        s.semear_documentos_do_ciclo(hoje);
        s.semear_vigias(inicio);
        s.semear_perguntas(hoje);
        s
    }

    fn encher_o_ciclo(&mut self, h: Competencia) {
        for (id, dia) in ANTES_DE_HOJE {
            if let Some(r) = self.recorrentes.iter_mut().find(|r| r.id == id) {
                r.versoes[0].frequencia = Frequencia::Mensal { dia };
            }
        }
        let no_dia = NO_MESMO_DIA
            .iter()
            .enumerate()
            .map(|(i, n)| (*n, 28, 4_500 + 1_900 * i as i64));
        // Uma conta vencida muito maior que o resto: a escala do gráfico tem de aguentar.
        for (i, (nome, dia, valor)) in no_dia
            .chain([("Acerto de imposto", 21, 4_800_000)])
            .enumerate()
        {
            let v = versao(
                Some(Centavos(valor)),
                Certeza::Confirmado,
                Fonte::Contrato,
                Frequencia::Mensal { dia },
                h,
                CONTA_CORRENTE,
                "Casa",
            );
            self.recorrentes.push(Recorrente {
                id: format!("rec_cheio_{i:02}"),
                nome: nome.into(),
                grupo: "Lar".into(),
                subgrupo: None,
                posicao: 1_000 + i as i64,
                natureza: Natureza::Saida,
                prazo: Prazo::SemFim,
                versoes: vec![v],
                pausas: Vec::new(),
                cancelamento: None,
                arquivado: false,
                excluido: None,
                versao_do_registro: 1,
            });
        }
    }

    /// As cinco perguntas do protótipo: um valor fora da faixa, dois lançamentos iguais, um
    /// boleto e um comprovante sem dono e um vigia em rascunho.
    fn semear_perguntas(&mut self, hoje: Data) {
        let ontem = hoje.somar_dias(-1);
        for (movimento, valor, quem) in [
            ("pluggy:txn_energia", 41_275, "Luz do Planalto"),
            ("pluggy:txn_guarda_1", 39_600, "Guarda Bem"),
            ("pluggy:txn_guarda_2", 39_600, "Guarda Bem"),
        ] {
            self.extrato.push(MovimentoDoExtrato {
                movimento: movimento.into(),
                data: ontem,
                valor: Centavos(-valor),
                conta_do_extrato: CONTA_CORRENTE.into(),
                descricao: "PIX ENVIADO".into(),
                tipo: "debito".into(),
                contraparte: Some(quem.into()),
                contraparte_doc: None,
                cnpj_do_comerciante: None,
            });
        }
        let documento = |nome: &str, tipo: &str, quem: &str, valor, comprova| DocumentoAchado {
            sha256: crate::demonstracao::hash_do_nome(nome),
            nome: nome.into(),
            tipo: tipo.into(),
            favorecido: Some(quem.into()),
            doc: None,
            valor: Some(Centavos(valor)),
            chegou: None,
            data: Some(hoje.somar_dias(-2)),
            vencimento: None,
            competencia: None,
            comprova_pagamento: comprova,
            canal_filtrado: true,
        };
        let mut iptu = documento(
            "iptu-cota-unica.pdf",
            "boleto",
            "Prefeitura de Vale Verde",
            84_250,
            false,
        );
        iptu.vencimento = Some(hoje.somar_dias(22));
        self.vigias.documentos.push(iptu);
        self.vigias.documentos.push(documento(
            "comprovante-pix-marina.pdf",
            "comprovante",
            "Marina Duarte",
            25_000,
            true,
        ));
    }

    /// Cada compromisso com o vigia do banco e, se espera documento, o de documento.
    fn semear_vigias(&mut self, desde: Competencia) {
        for it in ITENS {
            let faixa = Faixa {
                de: Centavos(it.valor * 93 / 100 / 100 * 100),
                ate: Centavos((it.valor * 107 / 100 + 99) / 100 * 100),
            };
            let quem = Quem {
                nome: Some(it.fornecedor.into()),
                ..Quem::default()
            };
            let mut vigias = vec![Vigia {
                id: format!("vig_banco_{}", it.id),
                estado: EstadoDoVigia::Ativo,
                procura: Procura::Banco {
                    conta: Some(it.conta.into()),
                    quem: quem.clone(),
                },
                faixa: Some(faixa),
            }];
            if it.id == ACADEMIA {
                vigias[0].estado = EstadoDoVigia::Rascunho;
            }
            if it.espera_documento {
                vigias.push(Vigia {
                    id: format!("vig_doc_{}", it.id),
                    estado: EstadoDoVigia::Ativo,
                    procura: Procura::Documento { tipo: None, quem },
                    faixa: Some(faixa),
                });
            }
            self.vigias.listas.push(VigiasDoCompromisso {
                recorrente: it.id.into(),
                desde,
                vigias,
            });
        }
    }

    /// O passado (seis meses) e os três primeiros dias do ciclo estão conciliados.
    fn semear_ciclo_pago(&mut self, hoje: Data) {
        let h = Competencia::de_data(hoje);
        let inicio_do_ciclo = ciclo_de(hoje).inicio;
        let mut n = 0;
        for it in ITENS {
            let meses = if it.id == ACADEMIA { -11 } else { -6 };
            for comp in (meses..=0).map(|d| h.somar_meses(d)) {
                let Some(oc) = self.ocorrencia_de(it.id, comp, hoje) else {
                    continue;
                };
                let antes = oc.vencimento < inicio_do_ciclo;
                if !(antes || (it.provada && oc.vencimento < hoje)) {
                    continue;
                }
                n += 1;
                let movimento = format!("pluggy:txn_ciclo_{n:03}");
                let sinal = if it.entrada { 1 } else { -1 };
                // Em julho a academia foi paga em dinheiro: o vigia não acharia.
                let quem = if it.id == ACADEMIA && comp.mes == 7 {
                    "Saque"
                } else {
                    it.fornecedor
                };
                self.extrato.push(MovimentoDoExtrato {
                    movimento: movimento.clone(),
                    data: oc.vencimento,
                    valor: Centavos(sinal * it.valor),
                    conta_do_extrato: it.conta.into(),
                    descricao: quem.to_uppercase(),
                    tipo: if it.entrada { "credito" } else { "debito" }.into(),
                    contraparte: Some(quem.into()),
                    contraparte_doc: None,
                    cnpj_do_comerciante: None,
                });
                self.conciliacoes.push(Conciliacao {
                    ocorrencia: oc.id,
                    movimento,
                    valor: Centavos(it.valor),
                    data: oc.vencimento,
                    confirmada: true,
                });
            }
        }
    }

    fn semear_documentos_do_ciclo(&mut self, hoje: Data) {
        let h = Competencia::de_data(hoje);
        let ciclo = ciclo_de(hoje);
        let agora = self.agora();
        for it in ITENS.iter().filter(|i| i.espera_documento) {
            let mut alvos = vec![(
                AlvoDoDocumento::Recorrente { id: it.id.into() },
                format!("contrato-{}.pdf", &it.id[4..]),
                TipoDeDocumento::Outro,
            )];
            if it.documento {
                let ocorrencia = (0..=1)
                    .filter_map(|d| self.ocorrencia_de(it.id, h.somar_meses(d), hoje))
                    .find(|o| o.vencimento >= ciclo.inicio && o.vencimento <= ciclo.fim);
                if let Some(o) = ocorrencia {
                    let (nome, tipo) = if it.provada {
                        (
                            format!("comprovante-{}.pdf", &it.id[4..]),
                            TipoDeDocumento::Comprovante,
                        )
                    } else {
                        (
                            format!("fatura-{}.pdf", &it.id[4..]),
                            TipoDeDocumento::Fatura,
                        )
                    };
                    alvos.push((AlvoDoDocumento::Ocorrencia { id: o.id }, nome, tipo));
                }
            }
            for (alvo, nome, tipo) in alvos {
                self.contador += 1;
                self.documentos.push(DocumentoVinculado {
                    id: format!("doc_{}", self.contador),
                    alvo,
                    sha256: crate::demonstracao::hash_do_nome(&nome),
                    tipo,
                    nome,
                    data: Some(hoje.somar_dias(-4)),
                    quando: agora.clone(),
                    autor: Autor::Usuario,
                    desvinculado: false,
                });
            }
        }
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn a_demonstracao_faz_as_cinco_perguntas_e_cada_resposta_se_desfaz() {
        use sbf_planejamento::{Motivo, Resposta};
        let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
        let mut s = PlanejamentoFicticio::do_ciclo(hoje);
        let perguntas = s.perguntas(hoje).expect("perguntas");
        let mut motivos: Vec<Motivo> = perguntas.iter().map(|p| p.motivo).collect();
        motivos.sort_by_key(|m| format!("{m:?}"));
        assert_eq!(
            motivos,
            [
                Motivo::Empate,
                Motivo::ForaDaFaixa,
                Motivo::Rascunho,
                Motivo::SemDono,
                Motivo::SemDono
            ],
            "{perguntas:#?}"
        );
        let rascunho = perguntas
            .iter()
            .find(|p| p.motivo == Motivo::Rascunho)
            .expect("rascunho");
        let t = rascunho.pre_teste.as_ref().expect("pré-teste");
        assert_eq!((t.meses, t.achados), (12, 11), "{t:?}");

        for p in &perguntas {
            let resposta = match p.motivo {
                Motivo::Empate => Resposta::Escolher {
                    achado: p.achados[0].chave().to_owned(),
                },
                Motivo::ForaDaFaixa => Resposta::AlargarFaixa {
                    achado: p.achados[0].chave().to_owned(),
                },
                Motivo::SemDono => Resposta::NaoEMeu,
                _ => Resposta::Ativar,
            };
            let antes = s.perguntas(hoje).expect("antes").len();
            let r = s
                .responder(&p.id, resposta.clone(), hoje, &Autor::Usuario)
                .expect("responder");
            let depois = s.perguntas(hoje).expect("depois").len();
            assert_eq!(depois, antes - 1, "{:?}", p.motivo);
            s.desfazer(&r.alteracao_id, Autor::Usuario)
                .expect("desfazer");
            assert_eq!(s.perguntas(hoje).expect("volta").len(), antes);
            s.responder(&p.id, resposta, hoje, &Autor::Usuario)
                .expect("de novo");
        }
        assert!(s.perguntas(hoje).expect("fim").is_empty());
    }

    #[test]
    fn o_dinheiro_acaba_antes_do_salario() {
        let hoje = Data::de_iso(HOJE_DO_CICLO).expect("data");
        let s = PlanejamentoFicticio::do_ciclo(hoje);
        let periodo = Periodo::Ciclo(ciclo_de(hoje));
        let c = s
            .controle(&periodo, Filtro::Todos, None, hoje)
            .expect("controle");
        assert_eq!(c.linhas.len(), ITENS.len());
        assert!(c.atrasadas_de_antes.is_empty(), "o passado está pago");
        assert_eq!(
            c.linhas.iter().filter(|o| o.conciliado.is_some()).count(),
            3
        );
    }
}
