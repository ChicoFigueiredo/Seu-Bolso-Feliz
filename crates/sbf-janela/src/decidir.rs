//! O **Decidir** (spec 19 §5), a parte pura: a ordem da fila, o que fica para depois, o
//! progresso, o foco numa pergunta e os textos de cada motivo com as suas respostas.

use sbf_planejamento::{
    Achado, Centavos, Competencia, DocumentoAchado, Faixa, Motivo, MovimentoDoExtrato, Pergunta,
    Resposta,
};

use crate::ciclo::{dia_mes, nome_do_mes, reais};

/// O id da pergunta que junta os vigias certeiros.
pub const CERTEIROS: &str = "certeiros";

/// Uma parada da fila.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Item {
    /// Na estreia, os rascunhos que não erraram nenhum mês, de uma vez.
    Certeiros(Vec<Pergunta>),
    Uma(Box<Pergunta>),
}

impl Item {
    pub fn id(&self) -> &str {
        match self {
            Self::Certeiros(_) => CERTEIROS,
            Self::Uma(p) => &p.id,
        }
    }
}

/// O rascunho que pode entrar no pacote: três meses ou mais, achou todos, sem empate.
pub fn certeiro(p: &Pergunta) -> bool {
    p.motivo == Motivo::Rascunho
        && p.pre_teste
            .as_ref()
            .is_some_and(|t| t.meses >= 3 && t.achados == t.meses && t.empates == 0)
}

fn ordem(m: Motivo) -> u8 {
    match m {
        Motivo::ForaDaFaixa => 0,
        Motivo::Empate => 1,
        Motivo::Divergencia => 2,
        Motivo::SemDono => 3,
        Motivo::Rascunho => 4,
    }
}

/// O que a sessão do Decidir lembra sobre a ordem.
#[derive(Debug, Clone, Default)]
pub struct Fila {
    /// As que ficaram para depois, na ordem em que foram adiadas.
    adiadas: Vec<String>,
    /// A pergunta por onde começar (o "Decidir" de um item).
    foco: Option<String>,
    /// O usuário preferiu ver os certeiros um por um.
    pub um_por_um: bool,
}

impl Fila {
    pub fn com_foco(foco: Option<String>) -> Self {
        Self {
            foco,
            ..Self::default()
        }
    }

    /// Vai para o fim da fila.
    pub fn adiar(&mut self, id: &str) {
        self.adiadas.retain(|a| a != id);
        self.adiadas.push(id.to_owned());
        if self.foco.as_deref() == Some(id) {
            self.foco = None;
        }
    }

    /// Volta para a frente: é o que se vê depois de desfazer a resposta dela.
    pub fn trazer(&mut self, id: &str) {
        self.adiadas.retain(|a| a != id);
        self.foco = Some(id.to_owned());
    }

    /// As perguntas abertas na ordem em que aparecem.
    pub fn itens(&self, perguntas: &[Pergunta]) -> Vec<Item> {
        let pacote: Vec<Pergunta> = perguntas.iter().filter(|p| certeiro(p)).cloned().collect();
        let em_pacote = !self.um_por_um && pacote.len() >= 2;
        let mut soltas: Vec<&Pergunta> = perguntas
            .iter()
            .filter(|p| !(em_pacote && certeiro(p)))
            .collect();
        soltas.sort_by_key(|p| ordem(p.motivo));
        let mut itens = Vec::new();
        if em_pacote {
            itens.push(Item::Certeiros(pacote));
        }
        itens.extend(soltas.into_iter().map(|p| Item::Uma(Box::new(p.clone()))));
        // O foco vem primeiro; as adiadas, no fim. A ordenação é estável.
        itens.sort_by_key(|i| {
            if self.foco.as_deref() == Some(i.id()) {
                0
            } else {
                self.adiadas
                    .iter()
                    .position(|a| a == i.id())
                    .map_or(1, |n| n + 2)
            }
        });
        itens
    }
}

/// Quanto da fila já foi: respondidas sobre respondidas mais o que falta.
pub fn progresso(respondidas: usize, faltam: usize) -> f32 {
    if faltam == 0 {
        return 1.0;
    }
    respondidas as f32 / (respondidas + faltam) as f32
}

/// O que a tela sabe do compromisso da pergunta.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Sobre {
    pub nome: String,
    pub faixa: Option<Faixa>,
    pub previsto: Option<Centavos>,
}

/// O que apertar uma resposta faz.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Escolha {
    Responder(Resposta),
    /// Abre o formulário de compromisso preenchido com o documento; `repete` diz se ele se
    /// repete ou acontece uma vez só.
    CompromissoNovo {
        repete: bool,
    },
    LigarAUm,
    /// Vai à Prova do compromisso com o vigia em edição.
    AjustarAntes,
    AbrirProva,
    AtivarCerteiros,
    UmPorUm,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Opcao {
    pub titulo: String,
    pub sub: String,
    pub escolha: Escolha,
}

fn opcao(titulo: impl Into<String>, sub: impl Into<String>, escolha: Escolha) -> Opcao {
    Opcao {
        titulo: titulo.into(),
        sub: sub.into(),
        escolha,
    }
}

fn respondendo(titulo: impl Into<String>, sub: impl Into<String>, r: Resposta) -> Opcao {
    opcao(titulo, sub, Escolha::Responder(r))
}

/// A pergunta como a tela escreve.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cartao {
    pub titulo: String,
    pub explicacao: String,
    pub opcoes: Vec<Opcao>,
}

/// Quem está do outro lado do movimento.
pub fn quem_do_movimento(m: &MovimentoDoExtrato) -> String {
    m.contraparte
        .clone()
        .filter(|c| !c.trim().is_empty())
        .unwrap_or_else(|| m.descricao.clone())
}

fn valor_do(a: &Achado) -> Centavos {
    match a {
        Achado::Movimento(m) => Centavos(m.valor.0.abs()),
        Achado::Documento(d) => Centavos(d.valor.map_or(0, |v| v.0.abs())),
    }
}

fn rotulo_do_achado(a: &Achado) -> String {
    match a {
        Achado::Movimento(m) => format!("{}, {}", quem_do_movimento(m), dia_mes(m.data)),
        Achado::Documento(d) => d.nome.clone(),
    }
}

fn lista(nomes: &[String]) -> String {
    match nomes.split_last() {
        Some((ultimo, [])) => ultimo.clone(),
        Some((ultimo, antes)) => format!("{} e {ultimo}", antes.join(", ")),
        None => String::new(),
    }
}

fn meses(faltaram: &[Competencia]) -> String {
    let nomes: Vec<String> = faltaram.iter().map(|c| nome_do_mes(c.mes).into()).collect();
    lista(&nomes)
}

fn do_empate(p: &Pergunta, s: &Sobre) -> Cartao {
    let quantos = p.achados.len();
    let iguais = p.achados.windows(2).all(|w| match (&w[0], &w[1]) {
        (Achado::Movimento(a), Achado::Movimento(b)) => {
            a.data == b.data && a.valor == b.valor && quem_do_movimento(a) == quem_do_movimento(b)
        }
        _ => false,
    });
    let explicacao = match p.achados.first() {
        Some(Achado::Movimento(m)) if iguais && quantos == 2 => format!(
            "Os dois saíram no dia {} para {}, com o mesmo valor. Pode ser uma cobrança repetida.",
            m.data.dia,
            quem_do_movimento(m)
        ),
        _ => format!("O vigia achou {quantos} que servem e não dá para escolher sozinho."),
    };
    let quantidade = if quantos == 2 {
        "Dois".to_owned()
    } else {
        quantos.to_string()
    };
    let mut opcoes: Vec<Opcao> = p
        .achados
        .iter()
        .map(|a| {
            respondendo(
                rotulo_do_achado(a),
                format!("{}. Concilia com este.", reais(valor_do(a))),
                Resposta::Escolher {
                    achado: a.chave().to_owned(),
                },
            )
        })
        .collect();
    opcoes.push(respondendo(
        "Nenhum destes",
        "O vigia continua procurando.",
        Resposta::Nenhum,
    ));
    Cartao {
        titulo: format!(
            "{quantidade} lançamentos parecidos. Qual é o de {}?",
            s.nome
        ),
        explicacao,
        opcoes,
    }
}

fn do_fora_da_faixa(p: &Pergunta, s: &Sobre) -> Cartao {
    let primeiro = p.achados.first();
    let valor = primeiro.map_or(Centavos(0), valor_do);
    let acima = s.faixa.is_none_or(|f| valor >= f.de);
    let quem = match primeiro {
        Some(Achado::Movimento(m)) => quem_do_movimento(m),
        Some(Achado::Documento(d)) => d.favorecido.clone().unwrap_or_else(|| d.nome.clone()),
        None => s.nome.clone(),
    };
    let faixa = s.faixa.map_or_else(String::new, |f| {
        format!(", fora da faixa de {} a {}", reais(f.de), reais(f.ate))
    });
    let um = p.achados.len() == 1;
    let explicacao = if um {
        format!(
            "O vigia do banco achou um débito de {} para {quem}{faixa}.",
            reais(valor)
        )
    } else {
        format!(
            "O vigia do banco achou {} lançamentos para {quem}{faixa}.",
            p.achados.len()
        )
    };
    let mut opcoes = Vec::new();
    for a in &p.achados {
        let v = valor_do(a);
        let achado = a.chave().to_owned();
        let titulo = if um {
            "Sim, é este. Só neste mês".to_owned()
        } else {
            format!("É este: {}, só neste mês", rotulo_do_achado(a))
        };
        opcoes.push(respondendo(
            titulo,
            format!("Concilia por {}. A faixa não muda.", reais(v)),
            Resposta::SoNesteMes {
                achado: achado.clone(),
            },
        ));
        if um {
            let abaixo = s.faixa.is_some_and(|f| v < f.de);
            opcoes.push(respondendo(
                "Sim, e alargue a faixa",
                format!(
                    "Concilia e passa a aceitar {} {}.",
                    if abaixo { "a partir de" } else { "até" },
                    reais(v)
                ),
                Resposta::AlargarFaixa { achado },
            ));
        }
    }
    opcoes.push(respondendo(
        if um { "Não é este" } else { "Não é nenhum" },
        "O vigia nunca mais sugere este débito.",
        Resposta::NaoE,
    ));
    let como = if acima { "caro" } else { "barato" };
    Cartao {
        titulo: format!("{} veio mais {como}. É este mesmo?", s.nome),
        explicacao,
        opcoes,
    }
}

fn da_divergencia(p: &Pergunta, s: &Sobre) -> Cartao {
    let extrato = match p.achados.first() {
        Some(Achado::Movimento(m)) => format!(
            "o extrato mostra {} em {}",
            reais(Centavos(m.valor.0.abs())),
            dia_mes(m.data)
        ),
        _ => "o extrato mostra outro valor".to_owned(),
    };
    Cartao {
        titulo: "O banco e o que você informou não batem. Qual vale?".to_owned(),
        explicacao: format!("{}: {extrato}.", s.nome),
        opcoes: vec![
            respondendo(
                "Vale o banco",
                "Fica o que saiu no extrato.",
                Resposta::ValeOBanco,
            ),
            respondendo(
                "Vale o que informei",
                "Desfaz a ligação com o banco.",
                Resposta::ValeOInformado,
            ),
            opcao(
                "Abrir a prova",
                "Vê os dois antes de escolher.",
                Escolha::AbrirProva,
            ),
        ],
    }
}

fn do_sem_dono(d: Option<&DocumentoAchado>) -> Cartao {
    let quem = d
        .and_then(|d| d.favorecido.clone())
        .unwrap_or_else(|| "quem não reconheci".to_owned());
    let titulo = match d.map(|d| (d.tipo.as_str(), d.comprova_pagamento)) {
        Some((_, true)) => match d.and_then(|d| d.favorecido.as_deref()) {
            Some(favorecido) => format!("De que é este pagamento para {favorecido}?"),
            None => "De que é este pagamento?".to_owned(),
        },
        Some(("boleto", _)) => format!("Chegou um boleto de {quem}. O que ele é?"),
        Some(("fatura", _)) => format!("Chegou uma fatura de {quem}. O que ela é?"),
        _ => format!("Chegou um documento de {quem}. O que ele é?"),
    };
    let mut explicacao = "Nenhum vigia reivindicou este documento.".to_owned();
    if let Some(v) = d.and_then(|d| d.vencimento) {
        explicacao.push_str(&format!(" Vence em {}.", dia_mes(v)));
    }
    Cartao {
        titulo,
        explicacao,
        opcoes: vec![
            opcao(
                "Compromisso novo, uma vez só",
                "Entra no ciclo com o vigia pronto.",
                Escolha::CompromissoNovo { repete: false },
            ),
            opcao(
                "Compromisso que se repete",
                "Cria um recorrente, com vigia.",
                Escolha::CompromissoNovo { repete: true },
            ),
            opcao(
                "Ligar a um que já existe",
                "Escolhe na lista.",
                Escolha::LigarAUm,
            ),
            respondendo(
                "Não é meu",
                "Sai da fila e fica guardado.",
                Resposta::NaoEMeu,
            ),
        ],
    }
}

fn do_rascunho(p: &Pergunta, s: &Sobre) -> Cartao {
    let explicacao = match &p.pre_teste {
        Some(t) if t.meses > 0 => {
            let mut e = format!(
                "No histórico, ele teria achado {} de {} {}.",
                t.achados,
                t.meses,
                if t.meses == 1 { "mês" } else { "meses" }
            );
            if !t.faltaram.is_empty() {
                e.push_str(&format!(" Faltou em {}.", meses(&t.faltaram)));
            }
            if t.empates > 0 {
                e.push_str(" Houve mês com mais de um lançamento parecido.");
            }
            e
        }
        _ => "Ele ainda não tem histórico para se provar.".to_owned(),
    };
    Cartao {
        titulo: format!("Ativo o vigia de {}?", s.nome),
        explicacao,
        opcoes: vec![
            respondendo(
                "Ativar",
                "Passa a conciliar sozinho, com Desfazer.",
                Resposta::Ativar,
            ),
            opcao(
                "Ajustar antes",
                format!("Abre {} com o vigia em edição.", s.nome),
                Escolha::AjustarAntes,
            ),
            respondendo(
                "Descartar",
                format!("{} fica sem este vigia.", s.nome),
                Resposta::Descartar,
            ),
        ],
    }
}

/// O texto e as respostas de uma pergunta.
pub fn cartao(p: &Pergunta, s: &Sobre) -> Cartao {
    match p.motivo {
        Motivo::Empate => do_empate(p, s),
        Motivo::ForaDaFaixa => do_fora_da_faixa(p, s),
        Motivo::Divergencia => da_divergencia(p, s),
        Motivo::SemDono => do_sem_dono(match p.achados.first() {
            Some(Achado::Documento(d)) => Some(d),
            _ => None,
        }),
        Motivo::Rascunho => do_rascunho(p, s),
    }
}

/// A pergunta única dos certeiros.
pub fn cartao_dos_certeiros(nomes: &[String]) -> Cartao {
    let n = nomes.len();
    Cartao {
        titulo: format!("{n} vigias não erraram nenhum mês. Ativo todos?"),
        explicacao: format!(
            "No histórico, cada um achou todos os meses, sem empate: {}.",
            lista(nomes)
        ),
        opcoes: vec![
            opcao(
                format!("Ativar os {n} vigias certeiros"),
                "Passam a conciliar sozinhos. Um Desfazer volta todos.",
                Escolha::AtivarCerteiros,
            ),
            opcao(
                "Ver um por um",
                "Decidir cada vigia separadamente.",
                Escolha::UmPorUm,
            ),
        ],
    }
}

#[cfg(test)]
mod testes {
    use sbf_planejamento::{Data, IdOcorrencia, PreTeste};

    use super::*;

    fn pergunta(id: &str, motivo: Motivo) -> Pergunta {
        Pergunta {
            id: id.into(),
            motivo,
            ocorrencia: Some(IdOcorrencia {
                recorrente: id.into(),
                competencia: Competencia { ano: 2026, mes: 12 },
                parcela: None,
            }),
            vigia: None,
            achados: Vec::new(),
            pre_teste: None,
        }
    }

    fn rascunho(id: &str, meses: u32, achados: u32, empates: u32) -> Pergunta {
        Pergunta {
            pre_teste: Some(PreTeste {
                meses,
                achados,
                empates,
                faltaram: Vec::new(),
            }),
            ..pergunta(id, Motivo::Rascunho)
        }
    }

    fn movimento(chave: &str, valor: i64) -> Achado {
        Achado::Movimento(MovimentoDoExtrato {
            movimento: chave.into(),
            data: Data::de_iso("2026-12-22").expect("data"),
            valor: Centavos(-valor),
            conta_do_extrato: "conta".into(),
            descricao: "PIX".into(),
            tipo: "debito".into(),
            contraparte: Some("Guarda Exemplo".into()),
            contraparte_doc: None,
            cnpj_do_comerciante: None,
        })
    }

    fn ids(itens: &[Item]) -> Vec<&str> {
        itens.iter().map(Item::id).collect()
    }

    #[test]
    fn a_ordem_e_por_motivo_com_os_certeiros_na_frente() {
        let p = [
            pergunta("sem", Motivo::SemDono),
            rascunho("c1", 6, 6, 0),
            rascunho("falhou", 12, 11, 0),
            pergunta("faixa", Motivo::ForaDaFaixa),
            rascunho("c2", 3, 3, 0),
            pergunta("empate", Motivo::Empate),
            rascunho("curto", 2, 2, 0),
            rascunho("empatou", 6, 6, 1),
        ];
        let fila = Fila::default();
        assert_eq!(
            ids(&fila.itens(&p)),
            [
                CERTEIROS, "faixa", "empate", "sem", "falhou", "curto", "empatou"
            ]
        );
        let um = Fila {
            um_por_um: true,
            ..Fila::default()
        };
        assert_eq!(um.itens(&p).len(), 8);
    }

    #[test]
    fn um_certeiro_sozinho_nao_vira_pacote() {
        let p = [rascunho("c1", 6, 6, 0), pergunta("sem", Motivo::SemDono)];
        assert_eq!(ids(&Fila::default().itens(&p)), ["sem", "c1"]);
    }

    #[test]
    fn adiar_manda_para_o_fim_e_o_foco_traz_para_a_frente() {
        let p = [
            pergunta("a", Motivo::Empate),
            pergunta("b", Motivo::ForaDaFaixa),
            pergunta("c", Motivo::SemDono),
        ];
        let mut fila = Fila::com_foco(Some("c".into()));
        assert_eq!(ids(&fila.itens(&p)), ["c", "b", "a"]);
        fila.adiar("c");
        fila.adiar("a");
        assert_eq!(ids(&fila.itens(&p)), ["b", "c", "a"]);
        // Só sobraram adiadas: a primeira adiada volta primeiro.
        assert_eq!(ids(&fila.itens(&p[..1])), ["a"]);
        fila.trazer("a");
        assert_eq!(ids(&fila.itens(&p)), ["a", "b", "c"]);
    }

    #[test]
    fn o_progresso_vai_de_zero_a_um() {
        assert_eq!(progresso(0, 5), 0.0);
        assert_eq!(progresso(1, 3), 0.25);
        assert_eq!(progresso(0, 0), 1.0);
    }

    #[test]
    fn fora_da_faixa_oferece_so_neste_mes_alargar_e_nao() {
        let mut p = pergunta("x", Motivo::ForaDaFaixa);
        p.achados = vec![movimento("m1", 41_275)];
        let s = Sobre {
            nome: "Energia".into(),
            faixa: Some(Faixa {
                de: Centavos(29_500),
                ate: Centavos(34_100),
            }),
            previsto: None,
        };
        let c = cartao(&p, &s);
        assert_eq!(c.titulo, "Energia veio mais caro. É este mesmo?");
        assert!(
            c.explicacao
                .contains("fora da faixa de R$ 295,00 a R$ 341,00")
        );
        let respostas: Vec<&Escolha> = c.opcoes.iter().map(|o| &o.escolha).collect();
        assert_eq!(
            respostas,
            [
                &Escolha::Responder(Resposta::SoNesteMes {
                    achado: "m1".into()
                }),
                &Escolha::Responder(Resposta::AlargarFaixa {
                    achado: "m1".into()
                }),
                &Escolha::Responder(Resposta::NaoE),
            ]
        );
        // Com dois candidatos não há faixa a alargar sem saber qual: um por candidato.
        p.achados.push(movimento("m2", 20_000));
        assert_eq!(cartao(&p, &s).opcoes.len(), 3);
    }

    #[test]
    fn o_empate_lista_cada_um_e_nenhum() {
        let mut p = pergunta("x", Motivo::Empate);
        p.achados = vec![movimento("m1", 39_600), movimento("m2", 39_600)];
        let c = cartao(
            &p,
            &Sobre {
                nome: "Guarda-móveis".into(),
                ..Sobre::default()
            },
        );
        assert_eq!(c.opcoes.len(), 3);
        assert!(c.explicacao.contains("Pode ser uma cobrança repetida"));
        assert_eq!(c.opcoes[2].escolha, Escolha::Responder(Resposta::Nenhum));
    }

    #[test]
    fn o_rascunho_conta_o_que_o_historico_diz() {
        let mut p = rascunho("x", 12, 11, 0);
        if let Some(t) = p.pre_teste.as_mut() {
            t.faltaram = vec![Competencia { ano: 2026, mes: 7 }];
        }
        let c = cartao(
            &p,
            &Sobre {
                nome: "Academia".into(),
                ..Sobre::default()
            },
        );
        assert_eq!(
            c.explicacao,
            "No histórico, ele teria achado 11 de 12 meses. Faltou em julho."
        );
    }
}
