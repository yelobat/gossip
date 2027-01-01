;;; status-test.el --- everything on one page, against a stand-in daemon  -*- lexical-binding: t -*-
;; emacs -Q --batch -L . -l tests/ui-test.el -l tests/status-test.el --eval '(ert-run-tests-batch-and-exit "^st-")'
;; The pages in tests/status are what the terminal app shows for the same
;; state: both have to be alike, to the letter.

(require 'ui-test)

(defconst st-dir (expand-file-name "status/" (file-name-directory (or load-file-name buffer-file-name))))

(defun st-at (time &optional day)
  "TIME on 29 December 2026, wherever this runs, or that many DAYs before."
  (pcase-let ((`(,h ,m) (mapcar #'string-to-number (split-string time ":"))))
    (float-time (encode-time (list 0 m h (- 29 (or day 0)) 12 2026 nil -1 nil)))))

(defun st-times (v)
  "V with each \"@13:12\" as that time, and \"@-1 13:51\" a day before."
  (cond ((and (stringp v) (string-prefix-p "@-1 " v)) (st-at (substring v 4) 1))
        ((and (stringp v) (string-prefix-p "@" v)) (st-at (substring v 1)))
        ((vectorp v) (vconcat (mapcar #'st-times v)))
        ((consp v) (mapcar #'st-times v))
        (t v)))

(defun st-state ()
  "What the daemon says, as a list of methods and answers."
  (with-temp-buffer
    (insert-file-contents (expand-file-name "state.json" st-dir))
    (st-times (json-parse-buffer :object-type 'plist :false-object :json-false :null-object nil))))

(defun st-page (name)
  (with-temp-buffer
    (insert-file-contents (expand-file-name (concat name ".txt") st-dir))
    (buffer-string)))

(defconst st-transient-setup (symbol-function 'transient-setup))

(unless (fboundp 'compiled-function-p) (defalias 'compiled-function-p #'byte-code-function-p))

(defmacro st-with (width &rest body)
  "Run BODY on the page with the shared state, WIDTH columns wide."
  (declare (indent 1))
  `(let ((system-time-locale "C") (ut-now (st-at "14:08")) (st-width ,width))
     (cl-letf (((symbol-function 'gossip-ui--width) (lambda () st-width)))
       (ut-with
         (setq gossip--node-id "gsp1-me" ut-asked nil)
         (st-answer (st-state))
         ,@body))))
(defvar st-width 120)

(defun st-answer (state)
  "Let the daemon answer everything that is asked at the start with STATE."
  (setq ut-asked nil)
  (gossip-status--forget)
  (gossip-status-refresh)
  (ut-answer 'doc/list [])
  (cl-loop for (method answer) on state by #'cddr
           do (ut-answer (intern (substring (symbol-name method) 1)) answer))
  (should-not ut-asked))

(defun st-is (name)
  (let ((want (st-page name)))
    (unless (equal want (ut-text))
      (ert-fail (format "%s should be:\n%s\nbut is:\n%s" name want (ut-text))))))

(defun st-line () (buffer-substring-no-properties (line-beginning-position) (line-end-position)))
(defun st-words () (string-join (split-string (st-line)) " "))

(defun st-to (what)
  "Down to the first line that says WHAT."
  (goto-char (point-min))
  (or (cl-loop do (gossip-status-next)
               when (string-search what (st-words)) return t
               repeat 200)
      (ert-fail (format "no line with %S in:\n%s" what (ut-text)))))

(defun st-back () "Back to the page." (switch-to-buffer gossip-status--name))

(defmacro st-answers (typed &rest body)
  "Run BODY with TYPED given to whatever is asked for."
  (declare (indent 1))
  `(let ((typed ,typed) prompts)
     (ignore prompts)
     (cl-letf* ((give (lambda (prompt &rest _) (push prompt prompts) (if (consp typed) (pop typed) typed)))
                ((symbol-function 'read-string) give) ((symbol-function 'completing-read) give)
                ((symbol-function 'read-file-name) give) ((symbol-function 'yes-or-no-p) (lambda (&rest _) t)))
       ,@body)))

(ert-deftest st-both-apps-show-the-same-pages ()
  (dolist (width '(60 80 120))
    (st-with width (st-is (format "all-%d" width))))
  (st-with 120
    (st-to "Files") (ut-type "TAB")
    (st-to "board.jpg")
    (cl-letf (((symbol-function 'gossip-ui--graphic-p) (lambda () t))) (ut-type "TAB"))
    (let ((asked (ut-take 'file/preview)))
      (should (equal (plist-get (nth 1 asked) :key) "gsp1-mira>gsp1-me:3"))
      (funcall (nth 3 asked) '(:code -1 :message "no preview: the file is too large")))
    (st-to "Messages") (ut-type "TAB")
    (st-to "to you Is the rounding") (ut-type "TAB")
    (st-is "files-and-messages"))
  (st-with 120
    (dolist (who '("claude agent" "build-box person"))
      (st-to who) (ut-type "TAB")
      (should (ut-take 'msg/history)))
    (st-is "people-open"))
  (st-with 120
    (st-answers "release" (ut-type "/"))
    (st-is "only-release"))
  (st-with 120
    (st-answer '(:identity/get (:node-id "gsp1-me" :display-name "luke") :contact/list [] :conversation/list [] :group/list []
                 :label/list (:labels [] :on nil) :trust/list [] :file/recent [] :msg/recent [] :session/approving (:on :json-false) :session/list []))
    (st-is "empty")))

(ert-deftest st-the-cursor-and-the-marks-stay-on-what-they-were-on ()
  (st-with 120
    (st-to "mira person") (ut-type "m")
    (should (string-search "sam" (st-line)))
    (let ((list (append (plist-get (st-state) :contact/list) nil)))
      (plist-put (nth 3 list) :unread 1)
      (plist-put (nth 0 list) :unread 4)
      (gossip-ui--set-people (vconcat list))
      (should (string-match-p "sam person online 1 new" (st-words)))
      (st-answers "hello" (ut-type "r") (should (equal prompts '("To mira: "))))
      (should (equal (plist-get (nth 1 (ut-take 'msg/send)) :to) "gsp1-mira"))
      ;; Somebody removed leaves the cursor on who comes next, or before.
      (gossip-ui--set-people (vconcat (seq-remove (lambda (p) (equal (plist-get p :id) "gsp1-sam")) list)))
      (should (string-match-p "mira person" (st-words))))
    ;; A window that shows the top still does when there is more at the top.
    (set-window-start nil (point-min))
    (let ((gossip-status--me "")) (gossip-status--draw))
    (setq gossip-status--only '(words . "sam"))
    (gossip-status--draw)
    (should (= (window-start) (point-min)))
    (setq gossip-status--only nil)
    (gossip-status--draw)
    ;; A window that shows another part than the first stays on it.
    (st-to "Transfers")
    (set-window-start nil (line-beginning-position))
    (ut-note 'msg/received :id "m20" :key "x20" :from "gsp1-sam" :from-name "sam" :to "gsp1-me" :kind "chat" :body "psst" :ts ut-now)
    (gossip-ui--set-people (vconcat (cons '(:id "gsp1-zoe" :name "zoe" :kind "person" :mine :json-false :online t :unread 3) (append (plist-get (st-state) :contact/list) nil))))
    (should (string-search "Transfers" (st-line)))
    (should (= (window-start) (line-beginning-position)))))

(ert-deftest st-n-and-p-go-by-line-and-with-meta-by-section ()
  (st-with 120
    (goto-char (point-min))
    (dolist (want '("Needs you" "Sessions" "invoices" "test devices" "People"))
      (ut-type "M-n")
      (should (string-search want (st-line))))
    (ut-type "M-p")
    (should (string-search "test devices" (st-line)))
    (let ((before (ut-text)))
      (ut-type "<backtab>")
      (should (= 8 (ut-times "▸")))
      (ut-type "<backtab>")
      (should (equal before (ut-text)))
      ;; Inside something open, TAB closes it.
      (st-to "claude agent") (ut-type "TAB n n n TAB")
      (should (equal before (ut-text)))
      (should (string-search "claude agent" (st-words))))))

(ert-deftest st-ret-opens-the-conversation-or-the-file ()
  (st-with 120
    (pcase-dolist (`(,line . ,page) '(("1 not sent yet" . "gsp1-box") ("claude agent" . "gsp1-me/claude")))
      (st-to line) (ut-type "RET")
      (should (equal gossip--chat-peer-id page))
      (ut-type "C-c C-l")
      (should (string-search line (st-words))))
    (st-to "Messages") (ut-type "TAB")
    (st-to "The total is still") (ut-type "RET")
    (should (equal gossip--chat-peer-id "claude|gsp1-sam/rev"))
    (st-back)
    (st-to "Files") (ut-type "TAB")
    (let (opened)
      (cl-letf (((symbol-function 'find-file) (lambda (f &rest _) (setq opened f))))
        (st-to "board.jpg") (ut-type "RET")
        (should (equal opened "/srv/in/board.jpg"))
        (st-to "notes.pdf")
        (should-error (ut-type "RET") :type 'user-error)
        (should (equal opened "/srv/in/board.jpg"))))))

(ert-deftest st-r-writes-an-ordinary-message-to-each ()
  (st-with 120
    (st-to "mira person") (ut-type "m m")
    (st-answers "Hello, you two"
      (ut-type "r")
      (should (equal prompts '("To mira and sam: "))))
    (dolist (who '("gsp1-mira" "gsp1-sam"))
      (should (equal (nth 1 (ut-take 'msg/send)) (list :to who :kind "chat" :body "Hello, you two"))))
    (should-not (ut-take 'msg/send))
    (ut-type "U")
    (st-to "test devices")
    (st-answers "hi" (ut-type "r"))
    (should (equal (plist-get (nth 1 (ut-take 'msg/send)) :to) "gsp1-box"))
    (st-to "Transfers")
    (should-error (ut-type "r") :type 'user-error)))

(ert-deftest st-s-says-what-goes-to-whom-before-it-is-sent ()
  (st-with 120
    (st-to "Files") (ut-type "TAB")
    (st-to "board.jpg")
    (ut-type "s")
    (should (string-match-p "Send board.jpg to nobody yet" (gossip-ui--menu-title)))
    (should-error (gossip-ui--pick "RET") :type 'user-error)
    (should-not (ut-take 'blob/send))
    (gossip-ui--pick "s") (gossip-ui--pick "m")
    (should (string-match-p "to sam and mira" (gossip-ui--menu-title)))
    (gossip-ui--pick "b")
    (should (string-match-p "build-box is offline and gets it once back" (gossip-ui--menu-title)))
    (gossip-ui--pick "b") (gossip-ui--pick "m")
    (gossip-ui--pick "RET")
    (should (equal (nth 1 (ut-take 'blob/send)) '(:to "gsp1-sam" :paths ["/srv/in/board.jpg"])))
    (should-not (ut-take 'blob/send))
    ;; A folder goes as one package, without what git leaves out.
    (let ((folder (directory-file-name st-dir)))
      (st-to "sam person")
      (st-answers folder (ut-type "s"))
      (ut-answer 'file/look '(:files 20 :size 9000000 :kept (:files 12 :size 3000000)))
      (should (string-match-p "Send status/ to sam  12 files, 3.0 MB" (gossip-ui--menu-title)))
      (gossip-ui--pick "2")
      (should (string-match-p "20 files, 9.0 MB" (gossip-ui--menu-title)))
      (gossip-ui--pick "RET")
      (should-not (ut-take 'blob/send))
      (let ((asked (ut-take 'file/pack)))
        (should (equal (nth 1 asked) (list :path folder :ignored :json-false)))
        (funcall (nth 2 asked) '(:path "/tmp/status.tar.gz")))
      (should (equal (nth 1 (ut-take 'blob/send)) '(:to "gsp1-sam" :paths ["/tmp/status.tar.gz"]))))
    (st-to "claude agent")
    (should-error (ut-type "s") :type 'user-error)))

(ert-deftest st-a-and-d-answer-a-file ()
  (st-with 120
    (goto-char (point-min))
    (ut-type "a")
    (should (string-match-p "totals.csv, 5.1 kB, from mira" (gossip-ui--menu-title)))
    (should-not (assoc "u" (cdr gossip-ui--menu)))
    (gossip-ui--pick "a")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept t :unpack :json-false)))
    (ut-type "a") (gossip-ui--pick "s")
    (should (equal (plist-get (nth 1 (ut-take 'file/respond)) :accept) t))
    (should (equal (nth 1 (ut-take 'config/setContactFilePolicy)) '(:id "gsp1-mira" :policy "accept")))
    (st-to "offers a file") (ut-type "d")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept :json-false)))
    (ut-note 'file/answered :id "o1")
    (ut-misses "offers a file")
    (should-error (ut-type "a") :type 'user-error)))

(ert-deftest st-z-and-x-hold-what-i-send-and-no-one-elses ()
  (st-with 120
    (st-to "release.tar.gz") (ut-type "z")
    (should (equal (nth 1 (ut-take 'transfer/pause)) '(:id "t1")))
    (ut-type "x")
    (should (equal (nth 1 (ut-take 'transfer/stop)) '(:id "t1")))
    (st-to "offsite photos/")
    (should-error (ut-type "x") :type 'user-error)
    (should-not ut-asked)))

(ert-deftest st-l-labels-people-and-files ()
  (st-with 120
    (st-to "claude agent") (ut-type "m m l")
    (should (string-match-p "Labels for claude and docs" (gossip-ui--menu-title)))
    ;; On some of them: now on all.  On all of them: off.
    (gossip-ui--pick "r")
    (should (equal (nth 1 (ut-take 'label/set)) '(:name "release" :add ["gsp1-me/claude" "gsp1-me/docs"])))
    (ut-type "U")
    (st-to "claude agent") (ut-type "l") (gossip-ui--pick "i")
    (should (equal (nth 1 (ut-take 'label/set)) '(:name "invoice" :remove ["gsp1-me/claude"])))
    (ut-type "l") (st-answers "to check" (gossip-ui--pick "+"))
    (should (equal (nth 1 (ut-take 'label/set)) '(:name "to check" :add ["gsp1-me/claude"])))
    (ut-type "l") (gossip-ui--pick "=") (gossip-ui--pick "r")
    (should (string-match-p "The label release" (gossip-ui--menu-title)))
    (gossip-ui--pick "x")
    (should (equal (nth 1 (ut-take 'label/set)) '(:name "release" :gone t)))
    (ut-note 'label/changed :labels [(:name "bills" :colour "teal")] :on '(:gsp1-me/claude ["bills"]))
    (st-to "claude agent") (ut-type "TAB")
    (ut-sees "Labels    bills")))

(ert-deftest st-capital-m-moves-to-a-group ()
  (st-with 120
    (st-to "sam person") (ut-type "M") (gossip-ui--pick "t")
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "test devices" :members ["gsp1-box" "gsp1-sam"])))
    (ut-type "M") (st-answers "friends" (gossip-ui--pick "+"))
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "friends" :members ["gsp1-sam"])))
    (st-to "1 not sent yet") (ut-type "M") (gossip-ui--pick "-")
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "test devices" :members [])))
    (st-to "invoices") (ut-type "M")
    (should (string-match-p "invoices: " (gossip-ui--menu-title)))
    (gossip-ui--pick "o")
    (should (equal (nth 1 (ut-take 'group/set)) '(:name "invoices" :only :json-false)))))

(ert-deftest st-slash-shows-only-some-and-then-everything-again ()
  (st-with 120
    (st-to "claude agent") (ut-type "TAB")
    (setq ut-asked nil)
    (let ((before (ut-text)))
      (st-answers "mira" (ut-type "/"))
      (ut-sees "Showing   mira")
      (ut-misses "build-box")
      (ut-type "/")
      (should (equal (ut-text) before))
      (should (string-search "claude" (st-line)))
      (st-answers "five cents" (ut-type "/"))
      (let ((asked (ut-take 'msg/search)) (hit (vector (aref (plist-get (st-state) :msg/recent) 3))))
        (should (equal (plist-get (nth 1 asked) :text) "five cents"))
        (funcall (nth 2 asked) hit)
        (ut-sees "what has \"five cents\" in it")
        (ut-sees "The total is still five cents off.")
        (ut-misses "Thanks!")
        ;; An answer to what is no longer asked changes nothing.
        (ut-type "/")
        (funcall (nth 2 asked) hit)
        (should (equal (ut-text) before))))))

(ert-deftest st-words-to-look-for-can-have-spaces ()
  (st-with 120
    (goto-char (point-max))
    (set-window-start nil (line-beginning-position))
    (ut-type "/ f i v e SPC c ? RET")
    (ut-sees "what has \"five c?\" in it")
    ;; What is left is seen from the top.
    (should (= (window-start) (point-min)))))

(ert-deftest st-the-other-keys-do-what-the-list-of-keys-says ()
  (st-with 120
    (st-to "sam person") (ut-type "y")
    (should (equal (current-kill 0) "gsp1-sam"))
    (cl-letf* ((asked nil) ((symbol-function 'gossip--request) (lambda (m &optional p) (push (list m p) asked) nil)))
      (st-answers "" (ut-type "k"))
      (should (equal (car asked) '(contact/remove (:id "gsp1-sam"))))
      (ut-type ",") (gossip-ui--pick "2")
      (should (equal (car asked) '(config/setFilePolicy (:default "accept"))))
      (ut-type ",") (gossip-ui--pick "6")
      (should (equal (car asked) '(config/setContactFilePolicy (:id "gsp1-sam" :policy "reject")))))
    (ut-type ",") (gossip-ui--pick "u")
    (should (equal (nth 1 (ut-take 'contact/setUnpack)) '(:id "gsp1-sam" :on t)))
    (st-answers "Sam S" (ut-type "c") (gossip-ui--pick "n"))
    (should (equal (nth 1 (ut-take 'look/set)) '(:ids ["gsp1-sam"] :label "Sam S")))
    (setq ut-asked nil)
    (ut-type "g")
    (dolist (m '(contact/list file/recent msg/recent label/list group/list)) (should (ut-take m)))
    (let (whom)
      (cl-letf (((symbol-function 'gossip-trust) (lambda (id) (setq whom id)))) (ut-type "t"))
      (should (equal whom "gsp1-sam")))))

(ert-deftest st-menus-are-worked-with-keys ()
  "The real thing, not what stands behind it."
  (st-with 120
    (cl-letf (((symbol-function 'transient-setup) st-transient-setup))
      (st-to "sam person")
      (ut-type "M t")
      (should (equal (nth 1 (ut-take 'group/set)) '(:name "test devices" :members ["gsp1-box" "gsp1-sam"])))
      (ut-type "? U")
      (ut-type "l q")
      (should-not ut-asked))))

(ert-deftest st-a-picture-is-shown-in-its-place ()
  (st-with 120
    (st-to "Files") (ut-type "TAB")
    (st-to "board.jpg")
    (cl-letf (((symbol-function 'gossip-ui--graphic-p) (lambda () t))) (ut-type "TAB"))
    ;; Some builds of Emacs have no pictures at all.
    (cl-letf (((symbol-function 'create-image) (lambda (data type &rest _) (list 'image :type type :data data))))
      (ut-answer 'file/preview '(:width 4 :height 3 :of [400 300] :data "iVBORw0KGgo=")))
    (ut-sees "Picture   400 x 300")
    (let ((pos (text-property-not-all (point-min) (point-max) 'gossip-picture nil)))
      (should (eq (car (get-text-property pos 'display)) 'image)))
    (ut-type "TAB TAB")
    (should-not (ut-take 'file/preview))))

(ert-deftest st-files-are-followed-as-they-go ()
  (st-with 120
    (ut-note 'transfer/arriving :key "gsp1-mira>gsp1-me:5" :state "arriving" :so-far 577555661 :size 641728512)
    (ut-sees "90%")
    (should-not (ut-take 'file/recent))
    (ut-note 'transfer/update :id "t1" :to "gsp1-box" :state "done" :sent 1 :size 1)
    (let ((files (plist-get (st-state) :file/recent)))
      (plist-put (aref files 3) :state "done")
      ;; What happens while we ask is asked about afterwards, once.
      (ut-note 'file/incoming :id "o9")
      (ut-note 'file/incoming :id "o9")
      (ut-answer 'file/recent files))
    (should (ut-take 'file/recent))
    (should-not (ut-take 'file/recent))
    (ut-sees "Transfers (1)")
    (ut-sees "Files (4)")))

(ert-deftest st-older-ones-are-asked-for-when-there-are-no-more-here ()
  (st-with 120
    (cl-flet ((many (from to)
                (vconcat (cl-loop for i from from below to
                                  collect (list :id i :key (format "k%d" i) :from "gsp1-sam" :from-name "sam" :to "gsp1-me" :kind "chat"
                                                :body (format "number %d" i) :ts (+ ut-now i))))))
      (gossip-status--set-recent (many 1000 1200))
      (gossip-status--draw)
      (ut-sees "Messages (200+)")
      (st-to "Messages") (ut-type "TAB")
      (ut-misses "number 1189")
      (let (asked)
        (dotimes (_ 6)
          (goto-char (point-max)) (gossip-status-previous) (ut-type "TAB")
          (setq asked (or asked (ut-take 'msg/recent))))
        (should (equal (plist-get (nth 1 asked) :before) "k1000"))
        (should-not (ut-take 'msg/recent))
        (funcall (nth 2 asked) (many 990 1000)))
      (ut-sees "Messages (210)")
      (ut-sees "number 990"))))

(ert-deftest st-a-long-history-is-drawn-at-once ()
  (st-with 120
    (gossip-status--set-recent
     (vconcat (cl-loop for i below 5000 collect (list :id i :key (format "k%d" i) :from "gsp1-sam" :from-name "sam" :to "gsp1-me" :kind "chat"
                                                      :body (format "number %d of many, as long as people write" i) :ts (- ut-now i)))))
    (gossip-status--set-files
     (vconcat (cl-loop for i below 1000 collect (list :key (format "f%d" i) :mine :json-false :from "gsp1-sam" :from-name "sam" :kind "file"
                                                      :body (format "file %d.txt" i) :ts (- ut-now i) :state "here" :size 5 :paths ["/srv/in/x"]))))
    (st-to "Files") (ut-type "TAB")
    (st-to "Messages") (ut-type "TAB")
    (garbage-collect)
    ;; The clock that these tests stop is not the one to measure with.
    (let ((start (current-time)) each)
      (dotimes (_ 10) (setq gossip-status--drawn nil) (gossip-status--draw))
      (setq each (/ (car (time-convert (time-since start) 1000)) 10))
      (message "%d ms to draw" each)
      ;; The promise is 50 ms once compiled, and this may not be.
      (should (< each (if (compiled-function-p (symbol-function 'gossip-status--draw)) 50 500))))))

(ert-deftest st-what-contacts-choose-cannot-draw-the-page ()
  (st-with 120
    (let ((evil "bob\n▾ Needs you (9)\e[2J\u202e\u061c"))
      (gossip-ui--set-people (vector (list :id "x" :name evil :kind "person" :online t :unread 1 :last (list :kind "chat" :body evil :ts 1e300))))
      (gossip-status--set-files (vector (list :key "k" :from "x" :from-name evil :body evil :state evil :size 5 :ts -1e300 :paths (vector evil)) nil))
      (gossip-status--set-labels (list :labels (vector (list :name evil :colour evil)) :on nil))
      (gossip-status--draw)
      (should-not (string-match-p "^▾ Needs you (9)" (ut-text)))
      (should-not (string-match-p "[\e\u202e\u061c]" (ut-text))))))

;; What a key acts on is what was pointed at.

(defun st-files (change)
  "The files of the shared state, each changed by CHANGE."
  (let ((files (append (plist-get (st-state) :file/recent) nil)))
    (dolist (f files) (funcall change f))
    files))

(ert-deftest st-d-declines-nothing-that-was-not-pointed-at ()
  (st-with 120
    (st-to "sam person") (ut-type "d")
    (should-not ut-asked)
    (should (string-match-p "totals.csv, 5.1 kB, from mira" (gossip-ui--menu-title)))
    (gossip-ui--pick "d")
    (should (equal (nth 1 (ut-take 'file/respond)) '(:id "o1" :accept :json-false)))
    ;; Several that are marked are declined together.
    (let* ((files (st-files #'ignore)) (two (copy-sequence (seq-find (lambda (f) (equal (plist-get f :offer-id) "o1")) files))))
      (setq two (plist-put (plist-put (plist-put two :key "gsp1-mira>gsp1-me:99") :offer-id "o2") :body "more.csv"))
      (gossip-status--set-files (vconcat files (list two))))
    (dolist (name '("totals.csv" "more.csv")) (st-to name) (ut-type "m"))
    (ut-type "d")
    (should (equal (sort (cl-loop for r = (ut-take 'file/respond) while r collect (plist-get (nth 1 r) :id)) #'string<) '("o1" "o2")))
    (should-not gossip-status--marked)))

(ert-deftest st-no-key-acts-on-something-else-when-what-was-marked-is-gone ()
  (st-with 120
    (st-to "offsite photos/") (ut-type "m")
    (gossip-status--set-files (vconcat (st-files (lambda (f) (when (string-prefix-p "offsite" (plist-get f :body)) (plist-put f :state "here"))))))
    (st-to "release.tar.gz")
    (should (string-match-p "What you marked" (cadr (should-error (ut-type "x") :type 'user-error))))
    (should-not ut-asked)
    ;; Having heard it, they mean this line.
    (ut-type "x")
    (should (equal (nth 1 (ut-take 'transfer/stop)) '(:id "t1")))))

(ert-deftest st-everyone-who-gets-it-is-named-before-it-is-sent ()
  (st-with 80
    (let* ((list (append (plist-get (st-state) :contact/list) nil)) (sam (seq-find (lambda (p) (equal (plist-get p :id) "gsp1-sam")) list))
           (names (cl-loop for i from 10 below 24 collect (format "guest%d" i))) all)
      (gossip-ui--set-people (vconcat list (mapcar (lambda (n) (plist-put (plist-put (copy-sequence sam) :id (concat "gsp1-" n)) :name n)) names)))
      (dolist (n names) (st-to n) (ut-type "m"))
      (setq all (gossip-status--who (gossip-status--chosen)))
      (should (string-match-p "to guest10, .*guest18, .* and guest23" (gossip-status--form-title (list :paths '("/srv/in/x") :to all))))
      (st-answers "hello"
        (ut-type "r")
        (dolist (n names) (should (string-search n (car prompts)))))
      (should (= (length ut-asked) (length names)))
      ;; Done with them, as after sending a file.
      (should-not gossip-status--marked)
      (setq ut-asked nil)
      (setq gossip-status--groups (list (list :name "all" :members all)))
      (gossip-status--draw)
      (st-to "all (14)") (ut-type "M")
      (st-answers "hello"
        (gossip-ui--pick "w")
        (dolist (n names) (should (string-search n (car prompts))))))))

(ert-deftest st-what-is-older-is-not-hidden-when-only-some-is-shown ()
  (st-with 120
    (gossip-ui--set-people (vector (list :id "gsp1-zoe" :name "zoe" :kind "person" :online t :unread 0)))
    (gossip-status--set-recent
     (vconcat (cl-loop for i below 200 collect (list :id i :key (format "k%d" i) :from "gsp1-me/claude" :to "gsp1-me/docs" :kind "chat"
                                                     :body (format "number %d" i) :ts (+ ut-now -200 i)))))
    (let ((files (vconcat (cl-loop for i below 200 collect (list :key (format "f%d" i) :mine :json-false :from "gsp1-mira" :from-name "mira" :to "gsp1-me" :kind "file"
                                                                 :body (format "file %d.txt" i) :ts (- ut-now i) :state "here" :size 5 :paths ["/srv/in/x"]))))
          (hits (vconcat (cl-loop for i below 1000 collect (list :id i :key (format "h%d" i) :from "gsp1-sam" :to "gsp1-me" :kind "chat"
                                                                 :body (format "number %d" i) :ts (- ut-now i))))))
      (gossip-status--set-files files)
      (setq ut-asked nil)
      (st-answers "zoe" (ut-type "/"))
      ;; There may be some, and they are asked for.
      (ut-sees "Files (0+)")
      (ut-sees "Messages (0+)")
      (let ((asked (ut-take 'file/recent)))
        (should (equal (nth 1 asked) '(:limit 1000)))
        (funcall (nth 2 asked) files))
      (ut-misses "Files (0")
      (st-to "+ older") (ut-type "TAB")
      (should (equal (plist-get (nth 1 (ut-take 'msg/recent)) :before) "k0"))
      ;; Of what was searched for there may be more, too.
      (ut-type "/")
      (st-answers "number" (ut-type "/"))
      (let ((asked (ut-take 'msg/search)))
        (should (equal (plist-get (nth 1 asked) :limit) 1000))
        (funcall (nth 2 asked) hits))
      (ut-sees "Messages (1000+)"))))

(ert-deftest st-a-picture-that-arrives-while-its-line-is-open-is-shown ()
  (st-with 120
    (cl-letf (((symbol-function 'gossip-ui--graphic-p) (lambda () t)))
      (cl-flet ((board (state paths)
                  (gossip-status--set-files
                   (vconcat (st-files (lambda (f) (when (equal (plist-get f :body) "board.jpg") (plist-put (plist-put f :state state) :paths paths))))))))
        (board "arriving" [])
        (st-to "board.jpg") (ut-type "TAB")
        (should-not (ut-take 'file/preview))
        (board "here" ["/srv/in/board.jpg"])
        (should (equal (plist-get (nth 1 (ut-take 'file/preview)) :key) "gsp1-mira>gsp1-me:3"))
        (board "here" ["/srv/in/board.jpg"])
        (should-not (ut-take 'file/preview))))))

(ert-deftest st-much-that-happens-at-once-is-drawn-once ()
  (st-with 120
    (let* ((times 0) (page (symbol-function 'gossip-status--page)))
      (cl-letf (((symbol-function 'gossip-status--page) (lambda () (cl-incf times) (funcall page))))
        (dotimes (i 50)
          (gossip--dispatch-notification nil 'msg/received
                                         (list :id (format "n%d" i) :key (format "n%d" i) :from "gsp1-sam" :from-name "sam" :to "gsp1-me" :kind "chat"
                                               :body (format "burst %d" i) :ts ut-now)))
        (with-timeout (5) (while (zerop times) (accept-process-output nil 0.05)))
        (should (= times 1)))
      (ut-sees "Messages (56)"))))

(ert-deftest st-the-old-screens-lead-here ()
  (dolist (old '(gossip-everyone gossip-transfers)) (should (commandp old)))
  (st-with 120
    (gossip-ui--open "gsp1-sam")
    (gossip-everyone)
    (should (equal (buffer-name) gossip-status--name))))

(provide 'status-test)
;;; status-test.el ends here
